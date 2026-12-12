// SPDX-License-Identifier: GPL-3.0-only
const std = @import("std");
const Model = @import("model.zig").Model;
const Mesh = @import("mesh.zig").Mesh;
const c = @cImport({
    @cDefine("GL_GLEXT_PROTOTYPES", "1");
    @cInclude("GL/glcorearb.h");
    @cInclude("EGL/egl.h");
    @cInclude("EGL/eglext.h");
    @cInclude("png.h");
});
pub const Surface = c.EGLSurface;
pub const Size = struct { w: i32, h: i32 };
const targets = [_]u32{ c.GL_ARRAY_BUFFER, c.GL_ELEMENT_ARRAY_BUFFER };
pub const Renderer = struct {
    display: c.EGLDisplay,
    config: c.EGLConfig,
    context: c.EGLContext,
    program: u32 = 0,
    aspect: i32 = -1,
    resolution: i32 = -1,
    removal: i32 = -1,
    buffers: [2]u32 = undefined,
    scene: ?u64 = null,

    pub fn init(native: ?*anyopaque, msaa: bool) !Renderer {
        const platform: u32 = if (native == null) c.EGL_PLATFORM_SURFACELESS_MESA else c.EGL_PLATFORM_WAYLAND_KHR;
        const d = c.eglGetPlatformDisplay(platform, native, null) orelse return error.NoEglDisplay;
        if (c.eglInitialize(d, null, null) == 0) return error.EglInit;
        errdefer _ = c.eglTerminate(d);
        if (c.eglBindAPI(c.EGL_OPENGL_API) == 0) return error.NoGL;
        const surface: i32 = if (native == null) c.EGL_PBUFFER_BIT else c.EGL_WINDOW_BIT;
        const cfg = try chooseConfig(d, surface, if (msaa) 4 else 0);
        const ctx = c.eglCreateContext(d, cfg, null, &[_]i32{ c.EGL_CONTEXT_MAJOR_VERSION, 3, c.EGL_CONTEXT_MINOR_VERSION, 3, c.EGL_CONTEXT_OPENGL_PROFILE_MASK, c.EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT, c.EGL_NONE }) orelse return error.NoCoreContext;
        return .{ .display = d, .config = cfg, .context = ctx };
    }
    fn chooseConfig(d: c.EGLDisplay, surface: i32, samples: i32) !c.EGLConfig {
        const attrs = [_]i32{ c.EGL_SURFACE_TYPE, surface, c.EGL_RENDERABLE_TYPE, c.EGL_OPENGL_BIT, c.EGL_RED_SIZE, 8, c.EGL_GREEN_SIZE, 8, c.EGL_BLUE_SIZE, 8, c.EGL_DEPTH_SIZE, 24, c.EGL_SAMPLES, samples, c.EGL_NONE };
        var count: i32 = 0;
        if (c.eglChooseConfig(d, &attrs, null, 0, &count) == 0 or count <= 0) return error.NoEglConfig;
        const configs = try std.heap.c_allocator.alloc(c.EGLConfig, @intCast(count));
        defer std.heap.c_allocator.free(configs);
        if (c.eglChooseConfig(d, &attrs, configs.ptr, count, &count) == 0) return error.NoEglConfig;
        // EGL_SAMPLES is a lower bound, including when zero was requested.
        for (configs[0..@intCast(count)]) |cfg| {
            var actual: i32 = -1;
            if (c.eglGetConfigAttrib(d, cfg, c.EGL_SAMPLES, &actual) != 0 and actual == samples) return cfg;
        }
        return error.NoEglConfig;
    }
    pub fn deinit(r: *Renderer) void {
        _ = c.eglMakeCurrent(r.display, null, null, null);
        // All GL names belong exclusively to this context.
        _ = c.eglDestroyContext(r.display, r.context);
        _ = c.eglTerminate(r.display);
    }
    pub fn window(r: *Renderer, native: *anyopaque) !Surface {
        return c.eglCreatePlatformWindowSurface(r.display, r.config, native, null) orelse error.WindowSurface;
    }
    pub fn release(r: *Renderer, s: Surface) void {
        if (c.eglGetCurrentSurface(c.EGL_DRAW) == s) _ = c.eglMakeCurrent(r.display, null, null, null);
        _ = c.eglDestroySurface(r.display, s);
    }
    fn attach(program: u32, kind: u32, src: [*:0]const u8) !void {
        const shader = c.glCreateShader(kind);
        defer c.glDeleteShader(shader);
        c.glShaderSource(shader, 1, @ptrCast(&src), null);
        c.glCompileShader(shader);
        var ok: i32 = 0;
        c.glGetShaderiv(shader, c.GL_COMPILE_STATUS, &ok);
        if (ok == 0) {
            var log: [2048]u8 = undefined;
            var n: i32 = 0;
            c.glGetShaderInfoLog(shader, log.len, &n, &log);
            std.log.err("{s}", .{log[0..@intCast(n)]});
            return error.ShaderCompile;
        }
        c.glAttachShader(program, shader);
    }
    fn setup(r: *Renderer) !void {
        var samples: i32 = 0;
        c.glGetIntegerv(c.GL_SAMPLES, &samples);
        std.log.info("OpenGL {s}, {s}, samples={d}", .{ c.glGetString(c.GL_VERSION), c.glGetString(c.GL_RENDERER), samples });
        r.program = c.glCreateProgram();
        try attach(r.program, c.GL_VERTEX_SHADER, @embedFile("vertex.glsl"));
        try attach(r.program, c.GL_FRAGMENT_SHADER, @embedFile("fragment.glsl"));
        c.glLinkProgram(r.program);
        var ok: i32 = 0;
        c.glGetProgramiv(r.program, c.GL_LINK_STATUS, &ok);
        if (ok == 0) return error.ShaderLink;
        c.glUseProgram(r.program);
        const bounds = @import("model.zig").bounds;
        c.glUniform3f(c.glGetUniformLocation(r.program, "bounds"), bounds[0], bounds[1], bounds[2]);
        r.aspect = c.glGetUniformLocation(r.program, "aspect");
        r.resolution = c.glGetUniformLocation(r.program, "resolution");
        r.removal = c.glGetUniformLocation(r.program, "removal");
        var vao: u32 = 0;
        c.glGenVertexArrays(1, &vao);
        c.glBindVertexArray(vao);
        c.glGenBuffers(2, &r.buffers);
        for (targets, r.buffers) |target, id| c.glBindBuffer(target, id);
        for (0..3) |i| {
            c.glEnableVertexAttribArray(@intCast(i));
            c.glVertexAttribPointer(@intCast(i), 3, c.GL_FLOAT, c.GL_FALSE, 36, @ptrFromInt(i * 12));
        }
        c.glEnable(c.GL_DEPTH_TEST);
        c.glEnable(c.GL_CULL_FACE);
        c.glClearColor(0, 0, 0, 1);
    }
    pub fn draw(r: *Renderer, s: Surface, size: Size, m: *Mesh, sim: *const Model, present: bool) !void {
        if (c.eglMakeCurrent(r.display, s, s, r.context) == 0) return error.MakeCurrent;
        // Frame callbacks and the shared poll deadline already pace presentation.
        if (present) _ = c.eglSwapInterval(r.display, 0);
        if (r.program == 0) try r.setup();
        const dirty = try m.update(std.heap.c_allocator, sim);
        if (r.scene != sim.scene) {
            for (targets, Mesh.capacity(sim), m.bytes()) |target, cap, b| {
                c.glBufferData(target, @intCast(cap), null, c.GL_DYNAMIC_DRAW);
                c.glBufferSubData(target, 0, @intCast(b.len), b.ptr);
            }
            r.scene = sim.scene;
        } else {
            for (targets, dirty) |target, d| {
                if (d.data.len != 0) c.glBufferSubData(target, @intCast(d.offset), @intCast(d.data.len), d.data.ptr);
            }
        }
        const w: f32 = @floatFromInt(size.w);
        const h: f32 = @floatFromInt(size.h);
        c.glViewport(0, 0, size.w, size.h);
        c.glClear(c.GL_COLOR_BUFFER_BIT | c.GL_DEPTH_BUFFER_BIT);
        c.glUniform1f(r.aspect, w / h);
        c.glUniform2f(r.resolution, w, h);
        c.glUniform1f(r.removal, @as(f32, @floatFromInt(sim.clear)) / 81);
        c.glDrawElements(c.GL_TRIANGLES, @intCast(m.indices.items.len), c.GL_UNSIGNED_INT, null);
        if (c.glGetError() != c.GL_NO_ERROR) return error.GLDraw;
        if (present and c.eglSwapBuffers(r.display, s) == 0) return error.Swap;
    }
    pub fn exportPng(r: *Renderer, size: Size, m: *Mesh, sim: *const Model) !void {
        const s = c.eglCreatePbufferSurface(r.display, r.config, &[_]i32{ c.EGL_WIDTH, size.w, c.EGL_HEIGHT, size.h, c.EGL_NONE }) orelse return error.Pbuffer;
        defer r.release(s);
        try r.draw(s, size, m, sim, false);
        const alloc = std.heap.c_allocator;
        const pixels = try alloc.alloc(u8, @intCast(size.w * size.h * 4));
        defer alloc.free(pixels);
        c.glReadPixels(0, 0, size.w, size.h, c.GL_RGBA, c.GL_UNSIGNED_BYTE, pixels.ptr);
        if (c.glGetError() != 0) return error.ReadPixels;
        var image = std.mem.zeroes(c.png_image);
        image.version = c.PNG_IMAGE_VERSION;
        image.width = @intCast(size.w);
        image.height = @intCast(size.h);
        image.format = c.PNG_FORMAT_RGBA;
        defer c.png_image_free(&image);
        if (c.png_image_write_to_stdio(&image, c.stdout, 0, pixels.ptr, -size.w * 4, null) == 0 or c.fflush(c.stdout) != 0) return error.WritePng;
    }
};
