#include "viewer.h"
#include "StepViewerVersion.h"
#include <appmodel.h>
#include <commctrl.h>
#include <shellapi.h>
#include <windowsx.h>
#include <algorithm>
#include <atomic>
#include <cmath>
#include <cwctype>
#include <fstream>
#include <memory>
#include <optional>
#include <thread>

#pragma comment(lib, "comctl32.lib")
#pragma comment(linker, "/manifestdependency:\"type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'\"")

namespace {
constexpr UINT Done = WM_APP + 1, PrepareRender = WM_APP + 2;
constexpr UINT Info = 100, Exit = 101, Recent = 200;
constexpr size_t RecentLimit = 10;

std::wstring wide(const std::string& s) {
    const int n = MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), nullptr, 0);
    std::wstring result(n, L'\0');
    MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), result.data(), n);
    return result;
}

fs::path executableDirectory() {
    std::wstring name(32768, L'\0');
    name.resize(GetModuleFileNameW(nullptr, name.data(), static_cast<DWORD>(name.size())));
    return fs::path(name).parent_path();
}

fs::path localAppData() {
    wchar_t location[32768]{};
    const auto n = GetEnvironmentVariableW(L"LOCALAPPDATA", location, static_cast<DWORD>(std::size(location)));
    return n && n < std::size(location) ? fs::path(location) : fs::temp_directory_path();
}

std::wstring packageFamily() {
    wchar_t family[PACKAGE_FAMILY_NAME_MAX_LENGTH + 1]{};
    UINT32 length = static_cast<UINT32>(std::size(family));
    if (GetCurrentPackageFamilyName(&length, family) != ERROR_SUCCESS) return {};
    return family;
}

Settings readSettings(const fs::path& file) {
    std::ifstream in(file);
    std::array<std::optional<Style>, 2> styles;
    std::array<unsigned, 2> checked{};
    int group = -1;
    for (std::string line; std::getline(in, line);) {
        if (line.starts_with("\xEF\xBB\xBF")) line.erase(0, 3);
        const auto end = line.find_last_not_of(" \t\r");
        if (end == std::string::npos) continue;
        line.resize(end + 1);
        if (line.starts_with("## "))
            group = line == "## Navigation" ? 0 : line == "## Zoom" ? 1 : -1;
        if (group < 0 || (!line.starts_with("- [x] ") && !line.starts_with("- [X] "))) continue;
        const auto profile = line.substr(6);
        if (profile == "Fusion" || profile == "SolidWorks") {
            ++checked[group];
            styles[group] = profile == "Fusion" ? Style::Fusion : Style::SolidWorks;
        }
    }
    return {checked[0] == 1 ? *styles[0] : Style::Fusion,
            checked[1] == 1 ? *styles[1] : Style::Fusion};
}

bool isStep(const fs::path& path) {
    auto ext = path.extension().wstring();
    for (auto& c : ext) c = static_cast<wchar_t>(std::towlower(c));
    return ext == L".step" || ext == L".stp";
}

Gesture gesture(Settings settings, bool ctrl, bool shift) {
    if (settings.zoom == Style::Fusion && ctrl && shift) return Gesture::Zoom;
    if (settings.zoom == Style::SolidWorks && shift &&
        (settings.navigation == Style::SolidWorks ? !ctrl : ctrl))
        return Gesture::Zoom;
    if (settings.navigation == Style::Fusion) {
        if (ctrl) return Gesture::None;
        return shift ? Gesture::Orbit : Gesture::Pan;
    }
    if (shift) return Gesture::None;
    return ctrl ? Gesture::Pan : Gesture::Orbit;
}

struct Loading {
    fs::path file;
    Mesh mesh;
    std::wstring error;
    std::jthread worker;
};

struct App {
    HWND window = nullptr;
    HMENU menu = nullptr, recentMenu = nullptr;
    const fs::path package = executableDirectory();
    const fs::path local = localAppData();
    const std::wstring family = packageFamily();
    const fs::path state = family.empty() ? local / L"StepViewer"
                                          : local / L"Packages" / family / L"LocalState";
    const fs::path settingsFile = (family.empty() ? package : state) / L"Settings.md";
    std::vector<fs::path> recents;
    Settings settings;
    View view;
    Render render;
    std::unique_ptr<Loading> active;
    std::optional<fs::path> pending;
    POINT position{};
    bool dragging = false;

    void title(const std::wstring& text) {
        SetWindowTextW(window, (L"StepViewer  |  " + text).c_str());
    }

    void start() {
        std::error_code ignored;
        fs::create_directories(state, ignored);
        if (!family.empty() && !fs::exists(settingsFile, ignored)) {
            const auto previous = local / L"Programs" / L"StepViewer" / L"Settings.md";
            if (!fs::copy_file(previous, settingsFile, fs::copy_options::skip_existing, ignored))
                fs::copy_file(package / L"Settings.md", settingsFile, fs::copy_options::skip_existing, ignored);
        }
        settings = readSettings(settingsFile);
        std::ifstream history(state / L"recent.txt", std::ios::binary);
        for (std::string line; recents.size() < RecentLimit && std::getline(history, line);)
            if (!line.empty()) recents.emplace_back(wide(line));
        menu = CreateMenu();
        auto exitMenu = CreatePopupMenu();
        recentMenu = CreatePopupMenu();
        AppendMenuW(menu, MF_POPUP, reinterpret_cast<UINT_PTR>(recentMenu), L"最近開いたファイル");
        AppendMenuW(menu, MF_POPUP, reinterpret_cast<UINT_PTR>(exitMenu), L"終了");
        AppendMenuW(exitMenu, MF_STRING, Exit, L"メモリを解放して終了");
        AppendMenuW(menu, MF_STRING, Info, L"Info");
        SetMenu(window, menu);
        updateMenu();
        DragAcceptFiles(window, TRUE);
    }

    void updateMenu() {
        while (GetMenuItemCount(recentMenu) > 0) DeleteMenu(recentMenu, 0, MF_BYPOSITION);
        if (recents.empty()) AppendMenuW(recentMenu, MF_STRING | MF_GRAYED, 0, L"履歴なし");
        for (size_t i = 0; i < recents.size(); ++i) {
            std::wstring label;
            for (const auto c : recents[i].wstring()) {
                if (c == L'&') label += L'&';
                label += c;
            }
            AppendMenuW(recentMenu, MF_STRING, Recent + i, label.c_str());
        }
    }

    void remember(const fs::path& path) {
        const auto filename = path.wstring();
        std::erase_if(recents, [&](const fs::path& entry) {
            return CompareStringOrdinal(entry.c_str(), -1, filename.c_str(), -1, TRUE) == CSTR_EQUAL;
        });
        recents.insert(recents.begin(), path);
        if (recents.size() > RecentLimit) recents.resize(RecentLimit);
        std::ofstream history(state / L"recent.txt", std::ios::binary | std::ios::trunc);
        for (const auto& item : recents) {
            const auto utf8 = item.u8string();
            history.write(reinterpret_cast<const char*>(utf8.data()), static_cast<std::streamsize>(utf8.size()));
            history.put('\n');
        }
        updateMenu();
    }

    void showInfo() {
        std::wstring description = L"StepViewer " STEPVIEWER_VERSION L"\n"
            L"SolidCore 1.0.1（SolidCraft v0.60.1 のソース）\n"
            L"SolidCore: Apache-2.0\n"
            L"SolidCraft: MIT OR Apache-2.0\n\n";
        auto licenses = package / L"Licenses";
        if (family.empty()) {
            description += L"配布物のライセンス・帰属表示を開きますか？";
            if (MessageBoxW(window, description.c_str(), L"Info", MB_YESNO | MB_ICONINFORMATION) != IDYES) return;
        } else {
            constexpr int editSettings = 101, openLicenses = 102;
            const TASKDIALOG_BUTTON options[] = {
                {editSettings, L"Settings.md をメモ帳で編集"},
                {openLicenses, L"ライセンスとプライバシーポリシーを開く"}
            };
            TASKDIALOGCONFIG info{sizeof info};
            info.hwndParent = window;
            info.dwFlags = TDF_USE_COMMAND_LINKS | TDF_ALLOW_DIALOG_CANCELLATION;
            info.dwCommonButtons = TDCBF_CLOSE_BUTTON;
            info.pszWindowTitle = L"Info";
            info.pszContent = description.c_str();
            info.cButtons = static_cast<UINT>(std::size(options));
            info.pButtons = options;
            int choice = 0;
            if (FAILED(TaskDialogIndirect(&info, &choice, nullptr, nullptr))) {
                MessageBoxW(window, description.c_str(), L"Info", MB_OK);
                return;
            }
            if (choice == editSettings) {
                wchar_t system[MAX_PATH]{};
                const auto n = GetSystemDirectoryW(system, MAX_PATH);
                const auto file = L"\"" + settingsFile.wstring() + L"\"";
                if (!n || n >= MAX_PATH || reinterpret_cast<INT_PTR>(ShellExecuteW(window, L"open",
                        (fs::path(system) / L"notepad.exe").c_str(), file.c_str(), nullptr, SW_SHOWNORMAL)) <= 32)
                    MessageBoxW(window, settingsFile.c_str(), L"設定ファイルを開けませんでした", MB_OK | MB_ICONWARNING);
                return;
            }
            if (choice != openLicenses) return;
            std::error_code error;
            const auto accessible = state / L"Licenses";
            fs::copy(licenses, accessible, fs::copy_options::recursive | fs::copy_options::overwrite_existing, error);
            if (!error) licenses = accessible;
        }
        ShellExecuteW(window, L"open", licenses.c_str(), nullptr, nullptr, SW_SHOWNORMAL);
    }

    void queue(fs::path file) {
        if (!isStep(file)) {
            title(L".step または .stp をドロップしてください");
            return;
        }
        std::error_code error;
        file = fs::absolute(file, error);
        if (error || !fs::is_regular_file(file, error)) {
            title(L"ファイルが見つかりません");
            return;
        }
        render.clear();
        InvalidateRect(window, nullptr, FALSE);
        pending = std::move(file);
        title(L"読み込み中  " + pending->filename().wstring());
        if (active) active->worker.request_stop();
        else launch();
    }

    void launch() {
        if (!pending) return;
        active = std::make_unique<Loading>();
        active->file = std::move(*pending);
        pending.reset();
        auto* job = active.get();
        active->worker = std::jthread([job, dir = package, history = state, destination = window](std::stop_token stop) {
            try { job->mesh = loadStep(job->file, dir, history, stop); }
            catch (const std::exception& error) { job->error = wide(error.what()); }
            PostMessageW(destination, Done, 0, 0);
        });
        // Let the graphics driver start while the worker reads the first model.
        if (!render.context) PostMessageW(window, PrepareRender, 0, 0);
    }

    void finished() {
        if (!active) return;
        active->worker.join();
        if (pending) {
            active.reset();
            launch();
            return;
        }
        if (active->mesh.vertices.empty()) {
            title(L"読み込み失敗  " + active->file.filename().wstring());
            if (!active->error.empty())
                MessageBoxW(window, active->error.c_str(), L"STEP 読み込み失敗", MB_OK | MB_ICONWARNING);
        } else if (render.initialize(window)) {
            render.upload(std::move(active->mesh));
            view = View{};
            view.pitch = 52;
            view.scale = 1.7;
            remember(active->file);
            title(active->file.filename().wstring());
        } else {
            title(L"3D 描画を初期化できませんでした");
        }
        active.reset();
        InvalidateRect(window, nullptr, FALSE);
    }

    void drop(HDROP dropHandle) {
        const auto count = DragQueryFileW(dropHandle, 0xffffffff, nullptr, 0);
        fs::path chosen;
        for (UINT i = 0; i < count && chosen.empty(); ++i) {
            std::wstring filename(DragQueryFileW(dropHandle, i, nullptr, 0) + 1, L'\0');
            filename.resize(DragQueryFileW(dropHandle, i, filename.data(), static_cast<UINT>(filename.size())));
            if (isStep(filename)) chosen = filename;
        }
        DragFinish(dropHandle);
        if (chosen.empty()) title(L".step または .stp をドロップしてください");
        else queue(std::move(chosen));
    }

    void zoom(double exponent, POINT anchor, bool follow) {
        const auto scale = std::clamp(view.scale * std::exp(std::clamp(exponent, -4.0, 4.0)), .02, 350.0);
        if (follow) {
            RECT area{};
            GetClientRect(window, &area);
            const auto unit = std::max(1L, std::min(area.right, area.bottom));
            const double x = (2.0 * anchor.x - area.right) / unit;
            const double y = (area.bottom - 2.0 * anchor.y) / unit;
            view.x = x + (view.x - x) * scale / view.scale;
            view.y = y + (view.y - y) * scale / view.scale;
        } else {
            const auto ratio = scale / view.scale;
            view.x *= ratio;
            view.y *= ratio;
        }
        view.scale = scale;
        InvalidateRect(window, nullptr, FALSE);
    }

    void move(POINT point, WPARAM keys) {
        if (!dragging) return;
        const double dx = double(point.x) - position.x;
        const double dy = double(point.y) - position.y;
        position = point;
        switch (gesture(settings, keys & MK_CONTROL, keys & MK_SHIFT)) {
            case Gesture::Orbit:
                view.yaw = std::remainder(view.yaw + .52 * dx, 360.0);
                view.pitch = std::remainder(view.pitch + .52 * dy, 360.0);
                break;
            case Gesture::Pan: {
                RECT size{};
                GetClientRect(window, &size);
                const double unit = std::max(1L, std::min(size.right, size.bottom));
                view.x += 2.0 * dx / unit;
                view.y -= 2.0 * dy / unit;
                break;
            }
            case Gesture::Zoom:
                zoom(-dy * .011, point, false);
                return;
            default: return;
        }
        InvalidateRect(window, nullptr, FALSE);
    }
};

LRESULT CALLBACK procedure(HWND window, UINT msg, WPARAM wParam, LPARAM lParam) {
    if (msg == WM_NCCREATE) {
        auto* app = static_cast<App*>(reinterpret_cast<CREATESTRUCTW*>(lParam)->lpCreateParams);
        app->window = window;
        SetWindowLongPtrW(window, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(app));
    }
    auto* app = reinterpret_cast<App*>(GetWindowLongPtrW(window, GWLP_USERDATA));
    if (!app) return DefWindowProcW(window, msg, wParam, lParam);
    const POINT point{GET_X_LPARAM(lParam), GET_Y_LPARAM(lParam)};
    switch (msg) {
        case WM_CREATE:
            app->start();
            return 0;
        case WM_ACTIVATE:
            if (LOWORD(wParam) != WA_INACTIVE) app->settings = readSettings(app->settingsFile);
            break;
        case WM_DROPFILES: app->drop(reinterpret_cast<HDROP>(wParam)); return 0;
        case PrepareRender:
            if (app->active && !app->render.context) app->render.initialize(window);
            return 0;
        case Done: app->finished(); return 0;
        case WM_COMMAND: {
            const auto id = LOWORD(wParam);
            if (id == Exit) DestroyWindow(window);
            else if (id == Info) app->showInfo();
            else if (id >= Recent && id - Recent < app->recents.size()) app->queue(app->recents[id - Recent]);
            return 0;
        }
        case WM_PAINT: app->render.paint(window, app->view); return 0;
        case WM_ERASEBKGND: return 1;
        case WM_SIZE: InvalidateRect(window, nullptr, FALSE); return 0;
        case WM_MBUTTONDOWN:
            app->dragging = true;
            app->position = point;
            SetCapture(window);
            return 0;
        case WM_MOUSEMOVE: app->move(point, wParam); return 0;
        case WM_MBUTTONUP:
            if (GetCapture() == window) ReleaseCapture();
            app->dragging = false;
            return 0;
        case WM_CAPTURECHANGED: app->dragging = false; return 0;
        case WM_MOUSEWHEEL: {
            POINT client = point;
            ScreenToClient(window, &client);
            app->zoom(GET_WHEEL_DELTA_WPARAM(wParam) / 120.0 * .14, client,
                      app->settings.zoom == Style::Fusion);
            return 0;
        }
        case WM_DESTROY:
            if (app->active) {
                app->active->worker.request_stop();
                app->active.reset();
            }
            app->render.close(window);
            PostQuitMessage(0);
            return 0;
    }
    return DefWindowProcW(window, msg, wParam, lParam);
}
}

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE, PWSTR, int show) {
    SetProcessDPIAware();
    App app;
    WNDCLASSW type{};
    type.style = CS_OWNDC;
    type.lpfnWndProc = procedure;
    type.hInstance = instance;
    type.hIcon = LoadIconW(instance, MAKEINTRESOURCEW(101));
    type.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    type.lpszClassName = L"NativeSolidCoreStepViewer";
    if (!RegisterClassW(&type)) return 1;
    const HWND window = CreateWindowExW(0, type.lpszClassName,
        L"StepViewer  |  STEPをここにドロップ", WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT,
        1100, 760, nullptr, nullptr, instance, &app);
    if (!window) {
        if (app.window) app.render.close(app.window);
        MessageBoxW(nullptr, L"ビューアを起動できませんでした。", L"StepViewer", MB_OK | MB_ICONERROR);
        return 1;
    }
    ShowWindow(window, show);
    int count = 0;
    auto** args = CommandLineToArgvW(GetCommandLineW(), &count);
    if (args && count > 1) app.queue(args[1]);
    if (args) LocalFree(args);
    MSG msg{};
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    return static_cast<int>(msg.wParam);
}
