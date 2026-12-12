// Wayland setup adapted from PaperToy, Copyright (c) 2025 sin-ack <sin-ack@protonmail.com>
// SPDX-License-Identifier: GPL-3.0-only
const std = @import("std");
const posix = std.posix;
const wayland = @import("wayland").client;
const wl = wayland.wl;
const zwlr = wayland.zwlr;
const wp = wayland.wp;
const gl = @import("renderer.zig");
const model = @import("model.zig");
const Mesh = @import("mesh.zig").Mesh;
const alloc = std.heap.c_allocator;
const eq = std.mem.eql;
const usage =
    \\runepaper-pipes [--screensaver] [--output NAME] [--frame-rate FPS]
    \\  [--seed U64] [--freeze-at N] [--joints classic|mixed] [--theme classic|jade]
    \\  [--no-msaa] [--status-fd FD | --export-still-png WIDTH HEIGHT > still.png]
    \\
;
const Options = struct {
    overlay: bool = false,
    output: ?[]const u8 = null,
    status_fd: ?i32 = null,
    fps: u32 = 30,
    seed: ?u64 = null,
    freeze: ?usize = null,
    theme: model.Theme = .classic,
    joints: model.Joints = .classic,
    size: ?gl.Size = null,
    msaa: bool = true,

    fn parse(args: []const []const u8) !Options {
        var o: Options = .{};
        var i: usize = 0;
        while (i < args.len) : (i += 1) {
            const key = args[i];
            if (eq(u8, key, "--screensaver")) {
                o.overlay = true;
                continue;
            }
            if (eq(u8, key, "--no-msaa")) {
                o.msaa = false;
                continue;
            }
            if (eq(u8, key, "--help")) return error.Help;
            i += 1;
            if (i == args.len) return error.MissingValue;
            const value = args[i];
            if (eq(u8, key, "--output")) {
                if (value.len == 0 or std.mem.startsWith(u8, value, "--")) return error.InvalidOutput;
                o.output = value;
            } else if (eq(u8, key, "--status-fd")) {
                for (value) |ch| if (!std.ascii.isDigit(ch)) return error.InvalidStatusFd;
                const fd = std.fmt.parseInt(u31, value, 10) catch return error.InvalidStatusFd;
                if (fd < 3 or o.status_fd != null) return error.InvalidStatusFd;
                o.status_fd = fd;
            } else if (eq(u8, key, "--seed")) {
                o.seed = try std.fmt.parseInt(u64, value, 10);
            } else if (eq(u8, key, "--frame-rate")) {
                o.fps = try std.fmt.parseInt(u32, value, 10);
                if (o.fps == 0 or o.fps > 1000) return error.InvalidFps;
            } else if (eq(u8, key, "--freeze-at")) {
                o.freeze = try std.fmt.parseInt(usize, value, 10);
            } else if (eq(u8, key, "--theme")) {
                o.theme = std.meta.stringToEnum(model.Theme, value) orelse return error.InvalidTheme;
            } else if (eq(u8, key, "--joints")) {
                o.joints = std.meta.stringToEnum(model.Joints, value) orelse return error.InvalidJoints;
            } else if (eq(u8, key, "--export-still-png")) {
                i += 1;
                if (i == args.len) return error.MissingValue;
                const w = try std.fmt.parseInt(u14, value, 10);
                const h = try std.fmt.parseInt(u14, args[i], 10);
                if (w == 0 or h == 0) return error.InvalidSize;
                o.size = .{ .w = w, .h = h };
            } else return error.UnknownOption;
        }
        if (o.status_fd != null and o.size != null) return error.InvalidStatusFd;
        return o;
    }
};

const Status = struct {
    const Event = enum { waiting, ready };
    fd: ?i32,
    signal: i32,
    last: ?Event = null,

    fn update(s: *Status, selected: bool, all_committed: bool) !void {
        const fd = s.fd orelse return;
        if (selected and !all_committed) return;
        const next: Event = if (selected) .ready else .waiting;
        if (s.last == next) return;
        var line: []const u8 = if (selected) "READY\n" else "WAITING_FOR_OUTPUT\n";
        // Keep shutdown responsive even when the supervisor's pipe is full.
        var fds = [_]posix.pollfd{
            .{ .fd = fd, .events = posix.POLL.OUT, .revents = 0 },
            .{ .fd = s.signal, .events = posix.POLL.IN, .revents = 0 },
        };
        while (line.len != 0) {
            _ = try posix.poll(&fds, -1);
            if (fds[1].revents != 0) return;
            // posix.write retries EINTR.
            const n = posix.write(fd, line) catch |err| switch (err) {
                error.WouldBlock => continue,
                error.BrokenPipe => {
                    s.fd = null;
                    return;
                },
                else => return err,
            };
            if (n == 0) return error.WriteZero;
            line = line[n..];
        }
        s.last = next;
    }
};
fn logicalAxis(mode: u32, factor: u64, fallback: u32) u32 {
    if (mode == 0) return fallback;
    return @intCast(@max(1, (@as(u64, mode) * 120 + factor / 2) / factor));
}
const Output = struct {
    id: u32,
    proxy: *wl.Output,
    name: ?[]u8 = null,
    ready: bool = false,
    committed: bool = false,
    removed: bool = false,
    closed: bool = false,
    dirty: bool = true,
    scale: u32 = 1,
    preferred: u32 = 0,
    surface: ?*wl.Surface = null,
    layer: ?*zwlr.LayerSurfaceV1 = null,
    viewport: ?*wp.Viewport = null,
    fractional: ?*wp.FractionalScaleV1 = null,
    window: ?*wl.EglWindow = null,
    pending: ?*wl.Callback = null,
    egl: gl.Surface = null,
    width: u32 = 0,
    height: u32 = 0,
    auto_width: bool = false,
    auto_height: bool = false,
    mode_width: u32 = 0,
    mode_height: u32 = 0,
    rotated: bool = false,

    fn metadata(_: *wl.Output, event: wl.Output.Event, o: *Output) void {
        switch (event) {
            .name => |n| {
                if (o.name) |old| alloc.free(old);
                o.name = alloc.dupe(u8, std.mem.sliceTo(n.name, 0)) catch null;
            },
            .scale => |s| {
                o.scale = @intCast(@max(1, s.factor));
                if (o.preferred == 0) o.refreshDerived();
            },
            .mode => |mode| {
                if (mode.flags.current and mode.width > 0 and mode.height > 0) {
                    o.mode_width = @intCast(mode.width);
                    o.mode_height = @intCast(mode.height);
                    o.refreshDerived();
                }
            },
            .geometry => |g| {
                o.rotated = switch (g.transform) {
                    .@"90", .@"270", .flipped_90, .flipped_270 => true,
                    else => false,
                };
                o.refreshDerived();
            },
            .done => o.ready = true,
            else => {},
        }
    }
    fn scale120(o: *const Output) u64 {
        return if (o.preferred != 0) o.preferred else @as(u64, o.scale) * 120;
    }
    fn refreshDerived(o: *Output) void {
        // Both flags stay false until the first layer configure.
        if (o.auto_width) o.width = logicalAxis(if (o.rotated) o.mode_height else o.mode_width, o.scale120(), if (o.width != 0) o.width else 1280);
        if (o.auto_height) o.height = logicalAxis(if (o.rotated) o.mode_width else o.mode_height, o.scale120(), if (o.height != 0) o.height else 720);
        o.dirty = true;
    }
    fn resize(o: *Output, w: u32, h: u32) void {
        o.auto_width = w == 0;
        o.auto_height = h == 0;
        // A zero axis may reuse the previous logical size until scale or mode changes.
        if (!o.auto_width) o.width = w;
        if (!o.auto_height) o.height = h;
        if (o.width == 0 or o.height == 0) o.refreshDerived();
        o.dirty = true;
    }
    fn configure(layer: *zwlr.LayerSurfaceV1, event: zwlr.LayerSurfaceV1.Event, o: *Output) void {
        switch (event) {
            .closed => o.closed = true,
            .configure => |cfg| {
                layer.ackConfigure(cfg.serial);
                o.resize(cfg.width, cfg.height);
            },
        }
    }
    fn setPreferred(o: *Output, scale: u32) void {
        o.preferred = scale;
        o.refreshDerived();
    }
    fn preferredScale(_: *wp.FractionalScaleV1, event: wp.FractionalScaleV1.Event, o: *Output) void {
        switch (event) {
            .preferred_scale => |s| o.setPreferred(s.scale),
        }
    }
    fn open(o: *Output, env: *Registry, overlay: bool) !void {
        const surface = try env.compositor.?.createSurface();
        o.surface = surface;
        const region = try env.compositor.?.createRegion();
        defer region.destroy();
        surface.setInputRegion(region);
        const layer = try env.shell.?.getLayerSurface(surface, o.proxy, if (overlay) .overlay else .background, "runepaper-pipes");
        o.layer = layer;
        layer.setListener(*Output, configure, o);
        layer.setExclusiveZone(-1);
        layer.setSize(0, 0);
        layer.setAnchor(.{ .top = true, .bottom = true, .left = true, .right = true });
        if (env.viewporter) |vp| {
            o.viewport = try vp.getViewport(surface);
            if (env.fractional) |manager| {
                o.fractional = try manager.getFractionalScale(surface);
                o.fractional.?.setListener(*Output, preferredScale, o);
            }
        }
        surface.commit();
    }
    fn frameDone(cb: *wl.Callback, _: wl.Callback.Event, o: *Output) void {
        cb.destroy();
        o.pending = null;
    }
    fn bufferSize(o: *const Output) gl.Size {
        const factor = o.scale120();
        return .{ .w = @intCast((o.width * factor + 60) / 120), .h = @intCast((o.height * factor + 60) / 120) };
    }
    fn render(o: *Output, r: *gl.Renderer, m: *Mesh, sim: *const model.Model) !void {
        const size = o.bufferSize();
        if (o.dirty) {
            if (o.viewport) |vp| vp.setDestination(@intCast(o.width), @intCast(o.height)) else o.surface.?.setBufferScale(@intCast(o.scale));
            if (o.window) |win| {
                win.resize(size.w, size.h, 0, 0);
            } else {
                o.window = try wl.EglWindow.create(o.surface.?, size.w, size.h);
                o.egl = try r.window(@ptrCast(o.window.?));
            }
            o.dirty = false;
        }
        if (o.pending == null) {
            o.pending = try o.surface.?.frame();
            o.pending.?.setListener(*Output, frameDone, o);
        }
        try r.draw(o.egl, size, m, sim, true);
    }
    fn destroy(o: *Output, r: *gl.Renderer) void {
        if (o.pending) |cb| cb.destroy();
        if (o.egl != null) r.release(o.egl);
        if (o.window) |w| w.destroy();
        if (o.fractional) |f| f.destroy();
        if (o.viewport) |v| v.destroy();
        if (o.layer) |l| l.destroy();
        if (o.surface) |s| s.destroy();
        if (o.name) |n| alloc.free(n);
        o.proxy.release();
        alloc.destroy(o);
    }
};
const Registry = struct {
    compositor: ?*wl.Compositor = null,
    shell: ?*zwlr.LayerShellV1 = null,
    viewporter: ?*wp.Viewporter = null,
    fractional: ?*wp.FractionalScaleManagerV1 = null,
    outputs: std.ArrayList(*Output) = .empty,
    failed: bool = false,
    // Dispatch first, then retire closed layers before rendering or polling.
    // A subsequent global_remove for a retired proxy is harmless.
    fn retire(env: *Registry, context: anytype, comptime dispose: fn (*Output, @TypeOf(context)) void) bool {
        var closed = false;
        var i: usize = 0;
        while (i < env.outputs.items.len) {
            const o = env.outputs.items[i];
            if (o.closed or o.removed) {
                closed = closed or o.closed;
                dispose(env.outputs.swapRemove(i), context);
            } else i += 1;
        }
        return closed;
    }
    fn listener(reg: *wl.Registry, event: wl.Registry.Event, env: *Registry) void {
        switch (event) {
            .global_remove => |g| for (env.outputs.items) |o| {
                if (o.id == g.name) o.removed = true;
            },
            .global => |g| {
                inline for (.{ wl.Compositor, zwlr.LayerShellV1, wp.Viewporter, wp.FractionalScaleManagerV1 }, .{ "compositor", "shell", "viewporter", "fractional" }, .{ 4, 1, 1, 1 }) |T, field, version| {
                    if (std.mem.orderZ(u8, g.interface, T.interface.name) == .eq and g.version >= version) {
                        @field(env, field) = reg.bind(g.name, T, version) catch null;
                        return;
                    }
                }
                if (std.mem.orderZ(u8, g.interface, wl.Output.interface.name) == .eq and g.version >= 4) {
                    env.add(reg, g.name) catch {
                        env.failed = true;
                    };
                }
            },
        }
    }
    fn add(env: *Registry, reg: *wl.Registry, id: u32) !void {
        const o = try alloc.create(Output);
        errdefer alloc.destroy(o);
        o.* = .{ .id = id, .proxy = try reg.bind(id, wl.Output, 4) };
        errdefer o.proxy.release();
        try env.outputs.append(alloc, o);
        o.proxy.setListener(*Output, Output.metadata, o);
    }
    fn deinit(env: *Registry, r: *gl.Renderer) void {
        for (env.outputs.items) |o| o.destroy(r);
        env.outputs.deinit(alloc);
        if (env.shell) |s| s.destroy();
        if (env.viewporter) |v| v.destroy();
        if (env.fractional) |f| f.destroy();
        if (env.compositor) |comp| comp.destroy();
    }
};
fn wait(display: *wl.Display, signal: i32, timeout: i32) !bool {
    if (!display.prepareRead()) return false;
    var prepared = true;
    defer if (prepared) display.cancelRead();
    var fds = [_]posix.pollfd{
        .{ .fd = display.getFd(), .events = posix.POLL.IN, .revents = 0 },
        .{ .fd = signal, .events = posix.POLL.IN, .revents = 0 },
    };
    switch (display.flush()) {
        .SUCCESS => {},
        .AGAIN => fds[0].events |= posix.POLL.OUT,
        else => return error.Flush,
    }
    _ = try posix.poll(&fds, timeout);
    if (fds[1].revents != 0) return true;
    if (fds[0].revents & (posix.POLL.ERR | posix.POLL.HUP | posix.POLL.NVAL) != 0) return error.Disconnected;
    if (fds[0].revents & posix.POLL.IN != 0) {
        prepared = false;
        if (display.readEvents() != .SUCCESS) return error.Dispatch;
    }
    return false;
}
fn live(opts: Options, sim: *model.Model, m: *Mesh, status: *Status) !void {
    const display = try wl.Display.connect(null);
    defer display.disconnect();
    var r = try gl.Renderer.init(@ptrCast(display), opts.msaa);
    defer r.deinit();
    const registry = try display.getRegistry();
    defer registry.destroy();
    var env: Registry = .{};
    defer env.deinit(&r);
    registry.setListener(*Registry, Registry.listener, &env);
    if (display.roundtrip() != .SUCCESS or display.roundtrip() != .SUCCESS) return error.Roundtrip;
    if (env.shell == null or env.compositor == null) return error.NoLayerShell;
    var timer = try std.time.Timer.start();
    const period = std.time.ns_per_s / opts.fps;
    var deadline: ?u64 = null;
    while (true) {
        if (display.dispatchPending() != .SUCCESS or env.failed) return error.Dispatch;
        const now = timer.read();
        const tick = deadline != null and now >= deadline.?;
        var active = false;
        const closed = env.retire(&r, Output.destroy);
        var selected = false;
        var all_committed = true;
        for (env.outputs.items) |o| {
            if (!o.ready) continue;
            if (opts.output) |name| if (!eq(u8, name, o.name orelse "")) continue;
            selected = true;
            if (o.surface == null) try o.open(&env, opts.overlay);
            if (o.width == 0 or o.height == 0) {
                all_committed = false;
                continue;
            }
            // Don't let a covered output hold up the others. If none can
            // accept a frame, block until the compositor wakes us.
            if (o.pending != null and !o.dirty) continue;
            if (!active and tick) sim.step();
            active = true;
            if (o.dirty or tick) {
                try o.render(&r, m, sim);
                if (opts.status_fd != null and !o.committed) {
                    // EGL has swapped the buffer, unlike the empty commit in open().
                    o.surface.?.commit();
                    o.committed = true;
                }
            }
            all_committed = all_committed and o.committed;
        }
        if (opts.status_fd == null and opts.overlay and closed and !selected) return;
        try status.update(selected, all_committed);
        if (active and opts.freeze == null and (tick or deadline == null)) {
            deadline = now + period;
        }
        const timeout: i32 = if (active and deadline != null) @intCast(@max(1, (deadline.? -| timer.read() + 999999) / 1000000)) else -1;
        if (try wait(display, status.signal, timeout)) break;
    }
}
fn attempt(opts: Options, sim: *model.Model, m: *Mesh, status: *Status) !void {
    if (opts.size) |size| {
        var r = try gl.Renderer.init(null, opts.msaa);
        defer r.deinit();
        try r.exportPng(size, m, sim);
    } else try live(opts, sim, m, status);
}
fn run(opts: Options, sim: *model.Model, m: *Mesh, signal: i32, comptime start: anytype) !void {
    // Unwind all surfaces before replacing the shared EGL config/context.
    // The model and retained mesh live outside both attempts.
    var status: Status = .{ .fd = opts.status_fd, .signal = signal };
    start(opts, sim, m, &status) catch |err| {
        if (!opts.msaa) return err;
        switch (err) {
            error.NoEglConfig, error.NoCoreContext, error.Pbuffer, error.WindowSurface, error.MakeCurrent => {},
            else => return err,
        }
        std.log.warn("4x MSAA failed ({s}); retrying without samples", .{@errorName(err)});
        var fallback = opts;
        fallback.msaa = false;
        try start(fallback, sim, m, &status);
    };
}
pub fn main() !u8 {
    const argv = try std.process.argsAlloc(alloc);
    defer std.process.argsFree(alloc, argv);
    const opts = Options.parse(argv[1..]) catch |err| {
        if (err != error.Help) std.log.err("{s}", .{@errorName(err)});
        std.debug.print("{s}", .{usage});
        return if (err == error.Help) 0 else 2;
    };
    if (opts.status_fd) |fd| {
        // Check before signalfd or Wayland can reuse an unopened descriptor.
        const flags = std.os.linux.fcntl(fd, posix.F.GETFL, 0);
        const access = flags & 3;
        if (std.os.linux.E.init(flags) != .SUCCESS or (access != 1 and access != 2)) {
            std.log.err("invalid or non-writable status fd: {d}", .{fd});
            return 2;
        }
        posix.sigaction(posix.SIG.PIPE, &.{ .handler = .{ .handler = posix.SIG.IGN }, .mask = posix.sigemptyset(), .flags = 0 }, null);
    }
    defer if (opts.status_fd) |fd| posix.close(fd);
    var sim = model.Model.init(opts.seed orelse std.crypto.random.int(u64), opts.theme, opts.joints);
    var m: Mesh = .{};
    defer m.deinit(alloc);
    if (opts.freeze) |n| sim.freezeAt(n);
    var signal: i32 = -1;
    if (opts.size != null) {
        if (opts.freeze == null) sim.freezeAt(1000);
    } else {
        var mask = posix.sigemptyset();
        posix.sigaddset(&mask, posix.SIG.TERM);
        posix.sigaddset(&mask, posix.SIG.INT);
        posix.sigprocmask(posix.SIG.BLOCK, &mask, null);
        signal = try posix.signalfd(-1, &mask, 0);
    }
    defer if (signal >= 0) posix.close(signal);
    try run(opts, &sim, &m, signal, attempt);
    return 0;
}
test "status fd accepts only nonstandard decimal descriptors in live mode" {
    for ([_][]const u8{ "0", "1", "2", "-1", "abc", "", "3_0", "2147483648" }) |value|
        try std.testing.expectError(error.InvalidStatusFd, Options.parse(&.{ "--status-fd", value }));
    try std.testing.expectError(error.MissingValue, Options.parse(&.{"--status-fd"}));
    try std.testing.expectError(error.InvalidStatusFd, Options.parse(&.{ "--status-fd", "3", "--export-still-png", "1", "1" }));
    try std.testing.expectError(error.InvalidStatusFd, Options.parse(&.{ "--export-still-png", "1", "1", "--status-fd", "3" }));
    try std.testing.expectEqual(3, (try Options.parse(&.{ "--status-fd", "3" })).status_fd.?);
    try std.testing.expectEqual(2147483647, (try Options.parse(&.{ "--status-fd", "2147483647" })).status_fd.?);
}
test "status waits for every first commit and repeats only after losing all targets" {
    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    defer posix.close(pipe[1]);
    var status: Status = .{ .fd = pipe[1], .signal = -1 };
    for (0..2) |_| {
        try status.update(false, true);
        try status.update(false, true);
        try status.update(true, false);
        try std.testing.expect(status.last == .waiting);
        try status.update(true, true);
        try status.update(true, false);
        try status.update(true, true);
    }
    var buf: [256]u8 = undefined;
    const n = try posix.read(pipe[0], &buf);
    try std.testing.expectEqualStrings("WAITING_FOR_OUTPUT\nREADY\n" ** 2, buf[0..n]);
}
test "CLI defaults and complete invocation" {
    const defaults = try Options.parse(&.{});
    try std.testing.expect(!defaults.overlay and defaults.fps == 30 and defaults.freeze == null);
    const o = try Options.parse(&.{ "--seed", "2", "--freeze-at", "1000", "--screensaver", "--theme", "jade", "--joints", "mixed", "--output", "DP-1", "--frame-rate", "24", "--export-still-png", "1280", "720", "--no-msaa" });
    try std.testing.expect(o.overlay and !o.msaa and o.seed == 2 and o.freeze == 1000 and o.fps == 24 and o.theme == .jade and o.joints == .mixed and o.size.?.h == 720 and o.size.?.w == 1280 and eq(u8, o.output.?, "DP-1"));
}
test "CLI rejects invalid and incomplete values" {
    try std.testing.expectError(error.InvalidFps, Options.parse(&.{ "--frame-rate", "0" }));
    try std.testing.expectError(error.InvalidTheme, Options.parse(&.{ "--theme", "red" }));
    try std.testing.expectError(error.InvalidJoints, Options.parse(&.{ "--joints", "red" }));
    try std.testing.expectError(error.MissingValue, Options.parse(&.{ "--export-still-png", "20" }));
    try std.testing.expectError(error.InvalidSize, Options.parse(&.{ "--export-still-png", "0", "20" }));
}
test "zero freeze builds only the starting ball even at maximum seed" {
    const opts = try Options.parse(&.{ "--seed", "18446744073709551615", "--freeze-at", "0" });
    var sim = model.Model.init(opts.seed.?, opts.theme, opts.joints);
    sim.freezeAt(opts.freeze.?);
    var mesh: Mesh = .{};
    defer mesh.deinit(std.testing.allocator);
    _ = try mesh.update(std.testing.allocator, &sim);
    try std.testing.expectEqual(1, mesh.built);
    try std.testing.expectEqual(768, mesh.indices.items.len);
}
test "initial and subsequent zero configure dimensions are independent" {
    for ([_][2]u32{ .{ 0, 0 }, .{ 0, 400 }, .{ 600, 0 } }) |cfg| {
        var o: Output = .{ .proxy = undefined, .id = 1, .scale = 2, .mode_width = 1920, .mode_height = 1080 };
        o.resize(cfg[0], cfg[1]);
        try std.testing.expectEqual(if (cfg[0] == 0) @as(u32, 960) else cfg[0], o.width);
        try std.testing.expectEqual(if (cfg[1] == 0) @as(u32, 540) else cfg[1], o.height);
        o.resize(800, 500);
        o.resize(cfg[0], cfg[1]);
        try std.testing.expectEqual(if (cfg[0] == 0) @as(u32, 800) else cfg[0], o.width);
        try std.testing.expectEqual(if (cfg[1] == 0) @as(u32, 500) else cfg[1], o.height);
    }
    var o: Output = .{ .proxy = undefined, .id = 1 };
    o.resize(0, 0);
    try std.testing.expect(o.width == 1280 and o.height == 720);
}
test "preferred scale before zero configure waits for configure and fits native pixels" {
    var o: Output = .{ .proxy = undefined, .id = 1, .scale = 2, .mode_width = 3840, .mode_height = 2160 };
    o.setPreferred(180);
    try std.testing.expect(o.width == 0 and o.height == 0);
    o.resize(0, 0);
    try std.testing.expect(o.width == 2560 and o.height == 1440);
    try std.testing.expectEqual(gl.Size{ .w = 3840, .h = 2160 }, o.bufferSize());
}
test "late preferred scale corrects both automatic axes and preserves explicit axes" {
    var o: Output = .{ .proxy = undefined, .id = 1, .scale = 2, .mode_width = 3840, .mode_height = 2160 };
    o.resize(0, 0);
    try std.testing.expect(o.width == 1920 and o.height == 1080);
    o.dirty = false;
    o.setPreferred(180);
    try std.testing.expect(o.dirty and o.width == 2560 and o.height == 1440);
    try std.testing.expectEqual(gl.Size{ .w = 3840, .h = 2160 }, o.bufferSize());
    o.resize(800, 0);
    o.setPreferred(150);
    try std.testing.expect(o.width == 800 and o.height == 1728);
    o.resize(0, 700);
    o.setPreferred(180);
    try std.testing.expect(o.width == 2560 and o.height == 700);
    o.resize(900, 600);
    o.dirty = false;
    o.setPreferred(0);
    try std.testing.expect(o.dirty and o.width == 900 and o.height == 600);
    try std.testing.expectEqual(gl.Size{ .w = 1800, .h = 1200 }, o.bufferSize());
}
test "fractional fallback rounds rotated mode axes to nearest logical pixel" {
    var o: Output = .{ .proxy = undefined, .id = 1, .scale = 2, .mode_width = 1366, .mode_height = 768, .rotated = true };
    o.setPreferred(180);
    o.resize(0, 0);
    try std.testing.expect(o.width == 512 and o.height == 911);
    o.setPreferred(0);
    try std.testing.expect(o.width == 384 and o.height == 683);
}
test "layer closure alone disposes the output exactly once and keeps peers" {
    const Probe = struct {
        fn dispose(o: *Output, id: *u32) void {
            id.* = o.id;
        }
    };
    var a: Output = .{ .proxy = undefined, .id = 1 };
    var b: Output = .{ .proxy = undefined, .id = 2 };
    var env: Registry = .{};
    defer env.outputs.deinit(std.testing.allocator);
    try env.outputs.appendSlice(std.testing.allocator, &.{ &a, &b });
    a.closed = true;
    var disposed: u32 = 0;
    try std.testing.expect(env.retire(&disposed, Probe.dispose));
    try std.testing.expect(disposed == 1 and !a.removed and env.outputs.items.len == 1 and env.outputs.items[0] == &b);
    try std.testing.expect(!env.retire(&disposed, Probe.dispose));
}
test "MSAA context and surface failures retry once without losing the scene" {
    const Fake = struct {
        fn start(opts: Options, sim: *model.Model, m: *Mesh, status: *Status) anyerror!void {
            if (opts.msaa) {
                sim.step();
                _ = try m.update(std.testing.allocator, sim);
                return switch (status.signal) {
                    0 => error.NoCoreContext,
                    1 => error.WindowSurface,
                    else => error.Pbuffer,
                };
            }
            try std.testing.expect(sim.cursor == 2 and m.built == 2);
            sim.step();
        }
    };
    for (0..3) |i| {
        var sim = model.Model.init(42, .classic, .classic);
        var m: Mesh = .{};
        defer m.deinit(std.testing.allocator);
        try run(.{}, &sim, &m, @intCast(i), Fake.start);
        try std.testing.expectEqual(3, sim.cursor);
    }
}
