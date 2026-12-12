#pragma once

#include <windows.h>
#include <array>
#include <filesystem>
#include <stop_token>
#include <string>
#include <vector>

namespace fs = std::filesystem;

struct Vertex {
    float x, y, z, nx, ny, nz;
};

using Matrix = std::array<double, 16>;
struct Draw {
    int first, count;
    Matrix placement;
};

struct Mesh {
    std::vector<Vertex> vertices;
    std::vector<Draw> draws;
};

enum class Style { Fusion, SolidWorks };
enum class Gesture { None, Orbit, Pan, Zoom };

struct Settings {
    Style navigation = Style::Fusion;
    Style zoom = Style::Fusion;
};

struct View {
    double yaw = -35, pitch = 25;
    double x = 0, y = 0, scale = 1.25;
};

struct Render {
    HDC dc = nullptr;
    HGLRC context = nullptr;
    unsigned buffer = 0;
    int count = 0;
    std::vector<Vertex> fallback;
    std::vector<Draw> draws;

    bool initialize(HWND window);
    void clear();
    void upload(Mesh mesh);
    void paint(HWND window, const View& view);
    void close(HWND window);
};

Mesh loadStep(const fs::path& path, const fs::path& package, const fs::path& state, std::stop_token stop);
