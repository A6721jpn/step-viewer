#include "viewer.h"
#include <bcrypt.h>
#include <algorithm>
#include <cmath>
#include <cstring>
#include <fstream>
#include <limits>
#include <optional>
#include <stdexcept>
#include <string_view>

namespace {

struct Handle {
    HANDLE value = nullptr;
    ~Handle() { if (value && value != INVALID_HANDLE_VALUE) CloseHandle(value); }
};

using MeshKey = std::array<unsigned char, 32>;
constexpr uintmax_t MeshLimit = 256 * 1024 * 1024;

std::optional<MeshKey> contentKey(HANDLE file, std::stop_token stop) {
    LARGE_INTEGER size{};
    if (file == INVALID_HANDLE_VALUE || !GetFileSizeEx(file, &size) || size.QuadPart > 512 * 1024 * 1024)
        return {};

    struct Sha256 {
        BCRYPT_ALG_HANDLE algorithm = nullptr;
        BCRYPT_HASH_HANDLE hash = nullptr;
        ~Sha256() {
            if (hash) BCryptDestroyHash(hash);
            if (algorithm) BCryptCloseAlgorithmProvider(algorithm, 0);
        }
    } sha;
    if (BCryptOpenAlgorithmProvider(&sha.algorithm, BCRYPT_SHA256_ALGORITHM, nullptr, 0) < 0 ||
        BCryptCreateHash(sha.algorithm, &sha.hash, nullptr, 0, nullptr, 0, 0) < 0)
        return {};

    std::array<unsigned char, 64 * 1024> bytes;
    while (!stop.stop_requested()) {
        DWORD n;
        if (!ReadFile(file, bytes.data(), static_cast<DWORD>(bytes.size()), &n, nullptr)) return {};
        if (!n) {
            MeshKey key;
            if (BCryptFinishHash(sha.hash, key.data(), static_cast<ULONG>(key.size()), 0) >= 0) return key;
            return {};
        }
        if (BCryptHashData(sha.hash, bytes.data(), n, 0) < 0) return {};
    }
    return {};
}

struct Scratch {
    fs::path path;

    Scratch() {
        const auto temp = fs::temp_directory_path();
        static unsigned sequence = 0;
        for (unsigned i = 0; i < 64; ++i) {
            auto candidate = temp / (L"StepViewer-" + std::to_wstring(GetCurrentProcessId())
                + L"-" + std::to_wstring(GetTickCount64()) + L"-" + std::to_wstring(++sequence));
            if (fs::create_directory(candidate)) {
                path = std::move(candidate);
                return;
            }
        }
        throw std::runtime_error("Could not create a temporary directory.");
    }
    ~Scratch() {
        if (!path.empty()) {
            std::error_code ignored;
            fs::remove_all(path, ignored);
        }
    }
};

std::wstring quote(const std::wstring& argument) {
    std::wstring result = L"\"";
    size_t slashes = 0;
    for (wchar_t c : argument) {
        if (c == L'\\') {
            ++slashes;
            continue;
        }
        result.append(c == L'"' ? 2 * slashes + 1 : slashes, L'\\');
        slashes = 0;
        result.push_back(c);
    }
    result.append(2 * slashes, L'\\');
    return result + L'"';
}

void run(const fs::path& executable, const std::vector<std::wstring>& args,
         const fs::path& output, const fs::path& errors, std::stop_token stop) {
    if (stop.stop_requested()) return;
    Handle job{CreateJobObjectW(nullptr, nullptr)};
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limit{};
    limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if (!job.value || !SetInformationJobObject(job.value, JobObjectExtendedLimitInformation,
                                               &limit, sizeof limit))
        throw std::runtime_error("Could not isolate the STEP loader.");

    SECURITY_ATTRIBUTES inherit{sizeof inherit, nullptr, TRUE};
    Handle out{CreateFileW(output.c_str(), GENERIC_WRITE, FILE_SHARE_READ,
                           &inherit, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr)};
    Handle err{CreateFileW(errors.c_str(), GENERIC_WRITE, FILE_SHARE_READ,
                           &inherit, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr)};
    Handle in{CreateFileW(L"NUL", GENERIC_READ, FILE_SHARE_READ,
                          &inherit, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr)};
    if (out.value == INVALID_HANDLE_VALUE || err.value == INVALID_HANDLE_VALUE ||
        in.value == INVALID_HANDLE_VALUE)
        throw std::runtime_error("Could not create loader output files.");

    STARTUPINFOW startup{};
    startup.cb = sizeof startup;
    startup.dwFlags = STARTF_USESTDHANDLES;
    startup.hStdOutput = out.value;
    startup.hStdError = err.value;
    startup.hStdInput = in.value;
    PROCESS_INFORMATION info{};
    std::wstring line = quote(executable.wstring());
    for (const auto& arg : args) line += L" " + quote(arg);
    if (!CreateProcessW(executable.c_str(), line.data(), nullptr, nullptr, TRUE,
                        CREATE_NO_WINDOW | CREATE_SUSPENDED, nullptr,
                        executable.parent_path().c_str(), &startup, &info))
        throw std::runtime_error("Could not start the STEP loader.");
    Handle process{info.hProcess}, thread{info.hThread};
    if (!AssignProcessToJobObject(job.value, process.value) ||
        ResumeThread(thread.value) == static_cast<DWORD>(-1)) {
        TerminateProcess(process.value, 1);
        WaitForSingleObject(process.value, INFINITE);
        throw std::runtime_error("Could not start the isolated STEP loader.");
    }
    const auto deadline = GetTickCount64() + 300000;
    for (;;) {
        const DWORD wait = WaitForSingleObject(process.value, 20);
        if (wait == WAIT_OBJECT_0) break;
        if (wait == WAIT_FAILED || stop.stop_requested() || GetTickCount64() >= deadline) {
            TerminateJobObject(job.value, 1);
            WaitForSingleObject(process.value, INFINITE);
            if (stop.stop_requested()) return;
            throw std::runtime_error("STEP loading did not finish.");
        }
    }
    DWORD status = 1;
    if (!GetExitCodeProcess(process.value, &status) || status != 0) {
        std::ifstream log(errors, std::ios::binary);
        std::string detail(512, '\0');
        log.read(detail.data(), static_cast<std::streamsize>(detail.size()));
        detail.resize(static_cast<size_t>(log.gcount()));
        throw std::runtime_error(detail.empty() ? "The STEP loader could not open this file." : detail);
    }
}

template<class T>
T number(const char* data) {
    T value;
    std::memcpy(&value, data, sizeof value);
    return value;
}

using Point = std::array<double, 3>;
constexpr Matrix Identity{1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1};

Point transform(const Matrix& m, const Point& p) {
    Point result{};
    for (size_t k = 0; k < 3; ++k)
        result[k] = m[k]*p[0] + m[4+k]*p[1] + m[8+k]*p[2] + m[12+k];
    return result;
}

struct Bounds {
    static constexpr auto inf = std::numeric_limits<double>::infinity();
    Point low{inf,inf,inf}, high{-inf,-inf,-inf};
    void include(const Point& p) {
        for (size_t i = 0; i < 3; ++i) {
            if (!std::isfinite(p[i])) throw std::runtime_error("Invalid mesh coordinates.");
            low[i] = std::min(low[i], p[i]);
            high[i] = std::max(high[i], p[i]);
        }
    }
    Point center() const {
        return {low[0]/2+high[0]/2, low[1]/2+high[1]/2, low[2]/2+high[2]/2};
    }
};

struct Part {
    const char* positions;
    const char* indices;
    const char* normals;
    size_t coordinateCount;
    size_t indexCount;
    std::vector<Matrix> placements;
    Point origin{};
};

Mesh decode(const fs::path& path, std::stop_token stop, const MeshKey* key = nullptr) {
    std::ifstream input(path, std::ios::binary | std::ios::ate);
    if (!input) return {};
    const auto end = input.tellg();
    const auto prefix = key ? sizeof(MeshKey) : 0;
    if (end < 0 || static_cast<uintmax_t>(end) < prefix) return {};
    const auto size = static_cast<uintmax_t>(end) - prefix;
    input.seekg(0);
    if (key) {
        MeshKey saved;
        if (!input.read(reinterpret_cast<char*>(saved.data()), saved.size()) || saved != *key) return {};
    }
    if (size < 24 || size > MeshLimit)
        throw std::runtime_error("The file has no usable display mesh, or its mesh exceeds 256 MB.");
    std::vector<char> bytes(static_cast<size_t>(size));
    if (!input.read(bytes.data(), static_cast<std::streamsize>(size)))
        throw std::runtime_error("Could not read the complete display mesh.");

    std::vector<Part> parts;
    size_t total = 0, occurrences = 0;
    for (size_t offset = 0; offset < bytes.size();) {
        auto left = bytes.size() - offset;
        if (left < 24) throw std::runtime_error("Incomplete display mesh.");
        std::vector<Matrix> placements;
        if (std::string_view(bytes.data() + offset, 8) == "SCINST01") {
            const auto n = number<uint64_t>(bytes.data() + offset + 8);
            if (!n || n > 10000 || n > (left - 16) / sizeof(Matrix))
                throw std::runtime_error("Invalid assembly size.");
            placements.resize(static_cast<size_t>(n));
            std::memcpy(placements.data(), bytes.data() + offset + 16, n * sizeof(Matrix));
            for (const auto& m : placements) {
                if (m[3] != 0 || m[7] != 0 || m[11] != 0 || m[15] != 1 ||
                    !std::all_of(m.begin(), m.end(), [](double v) { return std::isfinite(v); }))
                    throw std::runtime_error("Invalid assembly placement.");
            }
            offset += 16 + n * sizeof(Matrix);
            left = bytes.size() - offset;
            if (left < 24) throw std::runtime_error("Missing assembly geometry.");
        } else {
            placements.push_back(Identity);
        }
        occurrences += placements.size();
        if (occurrences > 10000) throw std::runtime_error("Too many assembly components.");
        const auto data = bytes.data() + offset;
        const auto tag = std::string_view(data, 8);
        const bool smooth = tag == "SCMESH02";
        const size_t header = smooth ? 32 : 24;
        if ((!smooth && tag != "SCMESH01") || left < header)
            throw std::runtime_error("Unsupported display mesh format.");
        const auto coords = number<uint64_t>(data + 8);
        const auto indices = number<uint64_t>(data + 16);
        const auto normals = smooth ? number<uint64_t>(data + 24) : 0;
        if (!coords || coords % 3 || !indices || indices % 3 ||
            coords > left / 8 || indices > left / 4 || normals > left / 8 ||
            (smooth && normals != indices * 3) ||
            header + coords * 8 + indices * 4 + normals * 8 > left ||
            indices > 9000000 - total)
            throw std::runtime_error("Invalid or excessively large display mesh.");
        const auto vertices = data + header;
        const auto faces = vertices + coords * 8;
        parts.push_back({vertices, faces, smooth ? faces + indices * 4 : nullptr,
                         static_cast<size_t>(coords), static_cast<size_t>(indices), std::move(placements)});
        total += static_cast<size_t>(indices);
        offset += header + static_cast<size_t>(coords * 8 + indices * 4 + normals * 8);
    }
    Bounds world;
    for (auto& part : parts) {
        Bounds local;
        for (size_t i = 0; i < part.coordinateCount; i += 3) {
            if ((i % 65535) == 0 && stop.stop_requested()) return {};
            local.include(number<Point>(part.positions + i * 8));
        }
        part.origin = local.center();
        // Fitting the view costs eight points per occurrence, regardless of triangle count.
        for (const auto& matrix : part.placements) {
            for (int i = 0; i < 8; ++i) {
                const Point corner{(i&1) ? local.high[0] : local.low[0],
                                   (i&2) ? local.high[1] : local.low[1],
                                   (i&4) ? local.high[2] : local.low[2]};
                world.include(transform(matrix, corner));
            }
        }
    }
    const auto center = world.center();
    const double diameter = std::hypot(world.high[0]-world.low[0], world.high[1]-world.low[1],
                                       world.high[2]-world.low[2]);
    if (!(diameter > 0) || !std::isfinite(diameter))
        throw std::runtime_error("The STEP has no displayable surface.");
    Mesh result;
    result.vertices.reserve(total);
    result.draws.reserve(occurrences);
    for (const auto& part : parts) {
        // Rebase before converting to floats, even for very distant assemblies.
        for (auto matrix : part.placements) {
            const auto origin = transform(matrix, part.origin);
            for (size_t i = 0; i < 3; ++i)
                matrix[12+i] = (origin[i] - center[i]) / diameter;
            result.draws.push_back({static_cast<int>(result.vertices.size()),
                                    static_cast<int>(part.indexCount), matrix});
        }
        for (size_t i = 0; i < part.indexCount; i += 3) {
            if ((i % 65535) == 0 && stop.stop_requested()) return {};
            Point p[3];
            for (size_t corner = 0; corner < 3; ++corner) {
                const auto j = number<uint32_t>(part.indices + (i + corner) * 4);
                if (j >= part.coordinateCount / 3) throw std::runtime_error("Invalid triangle index.");
                for (size_t k = 0; k < 3; ++k)
                    p[corner][k] = (number<double>(part.positions + (size_t(j) * 3 + k) * 8)
                                    - part.origin[k]) / diameter;
            }
            const Point a{p[1][0]-p[0][0], p[1][1]-p[0][1], p[1][2]-p[0][2]};
            const Point b{p[2][0]-p[0][0], p[2][1]-p[0][1], p[2][2]-p[0][2]};
            const Point flat{a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]};
            for (size_t corner = 0; corner < 3; ++corner) {
                Point normal = flat;
                if (part.normals) {
                    for (size_t k = 0; k < 3; ++k)
                        normal[k] = number<double>(part.normals + ((i+corner)*3+k)*8);
                }
                const double length = std::hypot(normal[0], normal[1], normal[2]);
                if (std::isfinite(length) && length > 1e-20)
                    for (auto& n : normal) n /= length;
                else
                    normal = {0, 0, 1};
                result.vertices.push_back({float(p[corner][0]), float(p[corner][1]), float(p[corner][2]),
                                           float(normal[0]), float(normal[1]), float(normal[2])});
            }
        }
    }
    return result;
}

} // namespace

Mesh loadStep(const fs::path& path, const fs::path& package, const fs::path& state, std::stop_token stop) {
    const auto cached = state / L"last-mesh-v1.bin";
    // Hold the source stable so the cache key describes the bytes the loader actually sees.
    Handle source{CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                             FILE_FLAG_SEQUENTIAL_SCAN, nullptr)};
    const auto key = contentKey(source.value, stop);
    if (key) {
        try {
            auto hit = decode(cached, stop, &*key);
            if (!hit.vertices.empty()) return hit;
        } catch (const std::runtime_error&) {
            // A missing or damaged cache is equivalent to a miss.
        }
    }
    if (stop.stop_requested()) return {};
    Scratch scratch;
    const auto mesh = scratch.path / L"mesh.bin";
    const auto error = scratch.path / L"errors.txt";
    const auto direct = package / L"SolidCoreLoader.exe";
    if (!fs::is_regular_file(direct))
        throw std::runtime_error("SolidCoreLoader.exe could not be found beside the viewer.");
    run(direct, {path.wstring(), mesh.wstring()}, scratch.path / L"loader.txt", error, stop);
    if (stop.stop_requested()) return {};
    if (!fs::is_regular_file(mesh)) throw std::runtime_error("SolidCore did not produce a display mesh.");
    auto result = decode(mesh, stop);
    if (key && !stop.stop_requested() && !result.vertices.empty()) {
        const auto staged = scratch.path / L"cache.bin";
        std::ifstream data(mesh, std::ios::binary);
        std::ofstream cache(staged, std::ios::binary);
        cache.write(reinterpret_cast<const char*>(key->data()), key->size());
        if (data) cache << data.rdbuf();
        cache.close();
        if (data && cache && !stop.stop_requested())
            MoveFileExW(staged.c_str(), cached.c_str(), MOVEFILE_REPLACE_EXISTING);
    }
    return result;
}
