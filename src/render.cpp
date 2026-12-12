#include "viewer.h"
#include <GL/gl.h>
#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <utility>

namespace {
constexpr GLenum ArrayBuffer = 0x8892;
constexpr GLenum StaticDraw = 0x88E4;
using GenBuffers = void (APIENTRY*)(GLsizei, GLuint*);
using BindBuffer = void (APIENTRY*)(GLenum, GLuint);
using BufferData = void (APIENTRY*)(GLenum, intptr_t, const void*, GLenum);
using DeleteBuffers = void (APIENTRY*)(GLsizei, const GLuint*);
GenBuffers genBuffers;
BindBuffer bindBuffer;
BufferData bufferData;
DeleteBuffers deleteBuffers;

template<class Function>
Function extension(const char* name) {
    const auto address = wglGetProcAddress(name);
    const auto id = reinterpret_cast<intptr_t>(address);
    return id <= 3 ? nullptr : reinterpret_cast<Function>(address);
}
}

bool Render::initialize(HWND window) {
    if (context) return true;
    dc = GetDC(window);
    if (!dc) return false;
    PIXELFORMATDESCRIPTOR format{};
    format.nSize = sizeof format;
    format.nVersion = 1;
    format.dwFlags = PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER;
    format.iPixelType = PFD_TYPE_RGBA;
    format.cColorBits = 24;
    format.cDepthBits = 24;
    if (!GetPixelFormat(dc)) {
        const int chosen = ChoosePixelFormat(dc, &format);
        if (!chosen || !SetPixelFormat(dc, chosen, &format)) {
            close(window);
            return false;
        }
    }
    context = wglCreateContext(dc);
    if (!context || !wglMakeCurrent(dc, context)) {
        close(window);
        return false;
    }
    genBuffers = extension<GenBuffers>("glGenBuffers");
    bindBuffer = extension<BindBuffer>("glBindBuffer");
    bufferData = extension<BufferData>("glBufferData");
    deleteBuffers = extension<DeleteBuffers>("glDeleteBuffers");
    glEnable(GL_DEPTH_TEST);
    glEnable(GL_NORMALIZE);
    glEnable(GL_LIGHTING);
    glEnable(GL_LIGHT0);
    glLightModeli(GL_LIGHT_MODEL_TWO_SIDE, GL_TRUE);
    glEnable(GL_COLOR_MATERIAL);
    glColorMaterial(GL_FRONT_AND_BACK, GL_AMBIENT_AND_DIFFUSE);
    const GLfloat ambient[] = {.36f, .39f, .43f, 1};
    glLightModelfv(GL_LIGHT_MODEL_AMBIENT, ambient);
    glClearColor(.103f, .122f, .145f, 1);
    return true;
}

void Render::clear() {
    if (buffer) {
        deleteBuffers(1, &buffer);
        buffer = 0;
        glFinish();
    }
    count = 0;
    std::vector<Vertex>().swap(fallback);
    std::vector<Draw>().swap(draws);
}

void Render::upload(Mesh mesh) {
    clear();
    count = static_cast<int>(mesh.vertices.size());
    draws = std::move(mesh.draws);
    if (genBuffers && bindBuffer && bufferData && deleteBuffers && count) {
        glGetError();
        genBuffers(1, &buffer);
        bindBuffer(ArrayBuffer, buffer);
        bufferData(ArrayBuffer, static_cast<intptr_t>(mesh.vertices.size() * sizeof(Vertex)),
                   mesh.vertices.data(), StaticDraw);
        bindBuffer(ArrayBuffer, 0);
        if (buffer && glGetError() == GL_NO_ERROR) return;
        if (buffer) deleteBuffers(1, &buffer);
        buffer = 0;
    }
    fallback = std::move(mesh.vertices);
}

void Render::paint(HWND window, const View& view) {
    PAINTSTRUCT paint{};
    BeginPaint(window, &paint);
    if (context) {
        RECT area{};
        GetClientRect(window, &area);
        const auto width = std::max(1L, area.right);
        const auto height = std::max(1L, area.bottom);
        const auto unit = static_cast<double>(std::min(width, height));
        glViewport(0, 0, width, height);
        glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
        if (count) {
            glMatrixMode(GL_PROJECTION);
            glLoadIdentity();
            glOrtho(-width/unit, width/unit, -height/unit, height/unit, -512, 512);
            glMatrixMode(GL_MODELVIEW);
            glLoadIdentity();
            const GLfloat light[] = {-0.45f, .85f, 1.5f, 0};
            glLightfv(GL_LIGHT0, GL_POSITION, light);
            glTranslated(view.x, view.y, 0);
            glScaled(view.scale, view.scale, view.scale);
            glRotated(view.pitch, 1, 0, 0);
            glRotated(view.yaw, 0, 0, 1);
            glColor3f(.54f, .76f, .87f);
            glEnableClientState(GL_VERTEX_ARRAY);
            glEnableClientState(GL_NORMAL_ARRAY);
            if (buffer) {
                bindBuffer(ArrayBuffer, buffer);
                glVertexPointer(3, GL_FLOAT, sizeof(Vertex), nullptr);
                glNormalPointer(GL_FLOAT, sizeof(Vertex), reinterpret_cast<const void*>(offsetof(Vertex, nx)));
            } else {
                glVertexPointer(3, GL_FLOAT, sizeof(Vertex), &fallback.front().x);
                glNormalPointer(GL_FLOAT, sizeof(Vertex), &fallback.front().nx);
            }
            for (const auto& draw : draws) {
                glPushMatrix();
                glMultMatrixd(draw.placement.data());
                glDrawArrays(GL_TRIANGLES, draw.first, draw.count);
                glPopMatrix();
            }
            if (buffer) bindBuffer(ArrayBuffer, 0);
            glDisableClientState(GL_NORMAL_ARRAY);
            glDisableClientState(GL_VERTEX_ARRAY);
        }
        SwapBuffers(dc);
    } else {
        SetDCBrushColor(paint.hdc, RGB(26, 31, 37));
        FillRect(paint.hdc, &paint.rcPaint, static_cast<HBRUSH>(GetStockObject(DC_BRUSH)));
    }
    EndPaint(window, &paint);
}

void Render::close(HWND window) {
    if (context) {
        clear();
        wglMakeCurrent(nullptr, nullptr);
        wglDeleteContext(context);
        context = nullptr;
    }
    if (dc) ReleaseDC(window, dc);
    dc = nullptr;
}
