// SPDX-License-Identifier: GPL-3.0-only
const std = @import("std");
const model = @import("model.zig");
const Vec = model.Vec;
const pi = std.math.pi;
const Vertex = extern struct { position: [3]f32, normal: [3]f32, color: [3]f32 };
fn scale(v: Vec, k: f32) Vec {
    return v * @as(Vec, @splat(k));
}
fn cross(a: Vec, b: Vec) Vec {
    return .{ a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0] };
}
fn fraction(i: usize, n: usize) f32 {
    return @as(f32, @floatFromInt(i)) / @as(f32, @floatFromInt(n));
}

pub const Range = struct { offset: usize, data: []const u8 };
pub const Mesh = struct {
    vertices: std.ArrayList(Vertex) = .empty,
    indices: std.ArrayList(u32) = .empty,
    scene: u64 = 0,
    built: usize = 0,
    color: Vec = undefined,

    pub fn deinit(m: *Mesh, alloc: std.mem.Allocator) void {
        m.vertices.deinit(alloc);
        m.indices.deinit(alloc);
    }
    pub fn bytes(m: *const Mesh) [2][]const u8 {
        return .{ std.mem.sliceAsBytes(m.vertices.items), std.mem.sliceAsBytes(m.indices.items) };
    }
    // Size GPU storage once for the plan. No vertex generation or uploads here.
    pub fn capacity(sim: *const model.Model) [2]usize {
        var v: usize = 0;
        var i: usize = 0;
        for (sim.events[0..sim.len]) |e| {
            if (e.kind != .start) {
                v += 16;
                i += 48;
            }
            switch (e.kind) {
                .tube => {},
                .elbow => {
                    v += 40;
                    i += 192;
                },
                .start, .ball, .end => {
                    v += 144;
                    i += 768;
                },
                .pot => {
                    v += 3 * 144 + 2 * 104;
                    i += 3 * 768 + 2 * 576;
                },
            }
        }
        return .{ v * @sizeOf(Vertex), i * @sizeOf(u32) };
    }
    pub fn update(m: *Mesh, alloc: std.mem.Allocator, sim: *const model.Model) ![2]Range {
        if (m.scene != sim.scene) {
            m.vertices.clearRetainingCapacity();
            m.indices.clearRetainingCapacity();
            m.scene = sim.scene;
            m.built = 0;
        }
        const offsets = [2]usize{ m.bytes()[0].len, m.bytes()[1].len };
        while (m.built < sim.cursor) : (m.built += 1) {
            // Reserve the largest possible event (tube plus a teapot) atomically.
            try m.vertices.ensureUnusedCapacity(alloc, 16 + 3 * 144 + 2 * 104);
            try m.indices.ensureUnusedCapacity(alloc, 48 + 3 * 768 + 2 * 576);
            m.append(sim.events[m.built]);
        }
        var ranges: [2]Range = undefined;
        for (&ranges, offsets, m.bytes()) |*r, o, b| r.* = .{ .offset = o, .data = b[o..] };
        return ranges;
    }
    // Join this ring to the previous ring with two triangles per side.
    fn ring(m: *Mesh, row: usize, sides: u32, center: Vec, u: Vec, v: Vec, radius: f32, latitude: f32, vertical: f32) void {
        const base: u32 = @intCast(m.vertices.items.len);
        for (0..sides) |j| {
            const angle = fraction(j, sides) * 2 * pi;
            var normal = scale(scale(u, @cos(angle)) + scale(v, @sin(angle)), @cos(latitude));
            normal[1] += @sin(latitude) / vertical;
            var p = center + scale(normal, radius);
            p[1] = center[1] + radius * normal[1] * vertical * vertical;
            m.vertices.appendAssumeCapacity(.{ .position = p, .normal = normal, .color = m.color });
            if (row != 0) {
                const x = base + @as(u32, @intCast(j));
                const y = base + @as(u32, @intCast((j + 1) % sides));
                m.indices.appendSliceAssumeCapacity(&.{ x - sides, y - sides, x, x, y - sides, y });
            }
        }
    }
    fn sphere(m: *Mesh, p: Vec, r: f32, h: f32) void {
        for (0..9) |i| {
            m.ring(i, 16, p, .{ 1, 0, 0 }, .{ 0, 0, -1 }, r, (fraction(i, 8) - 0.5) * pi, h);
        }
    }
    fn pot(m: *Mesh, p: Vec) void {
        m.sphere(p, 1.55, 0.8);
        m.sphere(p + Vec{ 0, 1.08, 0 }, 1, 0.28);
        m.sphere(p + Vec{ 0, 1.43, 0 }, 0.28, 1);
        for ([_]bool{ true, false }) |handle| {
            for (0..13) |i| {
                const t = fraction(i, 12);
                const a = (t - 0.5) * pi;
                const q: Vec = if (handle) .{ -1 - 1.3 * @cos(a), 0.85 * @sin(a), 0 } else .{ 1 + 1.6 * t, 1.6 * t * t - 0.35, 0 };
                const dx = if (handle) 1.3 * @sin(a) else 1.6;
                const dy = if (handle) 0.85 * @cos(a) else 3.2 * t;
                m.ring(i, 8, p + q, scale(.{ -dy, dx, 0 }, 1 / @sqrt(dx * dx + dy * dy)), .{ 0, 0, 1 }, if (handle) 0.22 else 0.58 - 0.32 * t, 0, 1);
            }
        }
    }
    fn append(m: *Mesh, e: model.Event) void {
        m.color = e.color;
        const p = e.corner;
        if (e.kind == .start) return m.sphere(p, 1.530734, 1);
        const radius = 1.00001;
        const d = e.dir;
        const u: Vec = if (d[0] == 0) .{ 1, 0, 0 } else .{ 0, 1, 0 };
        const v = cross(d, u);
        m.ring(0, 8, p - scale(d, if (e.trimmed) 7 - radius else 7), u, v, 1, 0, 1);
        m.ring(1, 8, p - scale(d, if (e.kind == .elbow) radius else 0), u, v, 1, 0, 1);
        switch (e.kind) {
            .start => unreachable,
            .tube => {},
            .end, .ball => m.sphere(p, 1.530734, 1),
            .pot => m.pot(p),
            .elbow => for (0..5) |i| {
                const a = fraction(i, 4) * pi / 2;
                const radial = scale(e.next, @cos(a)) - scale(d, @sin(a));
                m.ring(i, 8, p + scale(e.next - radial - d, radius), radial, cross(d, e.next), 1, 0, 1);
            },
        }
    }
};
test "append-only dirty bytes, packed stride, valid indices and idle update" {
    const alloc = std.testing.allocator;
    var m: Mesh = .{};
    defer m.deinit(alloc);
    var sim = model.Model.init(2, .classic, .mixed);
    const first = try m.update(alloc, &sim);
    try std.testing.expectEqual(144 * 36, first[0].data.len);
    try std.testing.expectEqual(768 * 4, first[1].data.len);
    sim.freezeAt(1000);
    const delta = try m.update(alloc, &sim);
    for (delta, first, m.bytes()) |d, f, b| {
        try std.testing.expectEqual(f.data.len, d.offset);
        try std.testing.expectEqual(b.len, d.offset + d.data.len);
    }
    for (m.indices.items) |i| try std.testing.expect(i < m.vertices.items.len);
    for (try m.update(alloc, &sim)) |d| try std.testing.expectEqual(0, d.data.len);
}
test "classic mesh counts for capped runs and scene rollover" {
    const alloc = std.testing.allocator;
    var m: Mesh = .{};
    defer m.deinit(alloc);
    var sim = model.Model.init(2, .classic, .classic);
    sim.freezeAt(1000);
    _ = try m.update(alloc, &sim);
    var balls: usize = 0;
    var elbows: usize = 0;
    for (sim.events[0..sim.cursor]) |e| {
        if (e.kind == .end or e.kind == .start) balls += 1;
        if (e.kind == .elbow) elbows += 1;
    }
    try std.testing.expectEqual(16000 + 40 * elbows + 144 * balls, m.vertices.items.len);
    try std.testing.expectEqual(48000 + 192 * elbows + 768 * balls, m.indices.items.len);
    sim.freezeAt(9999);
    for (0..84) |_| sim.step();
    const reset = try m.update(alloc, &sim);
    try std.testing.expectEqual(0, reset[0].offset);
    try std.testing.expectEqual(144, m.vertices.items.len);
}

test "full plans fit exact GPU storage and grow identically in batches" {
    const alloc = std.testing.allocator;
    for ([_]model.Joints{ .classic, .mixed }) |style| {
        var sim = model.Model.init(2, .jade, style);
        var incremental: Mesh = .{};
        defer incremental.deinit(alloc);
        var full: Mesh = .{};
        defer full.deinit(alloc);
        while (sim.cursor < sim.len) {
            sim.step();
            _ = try incremental.update(alloc, &sim);
        }
        _ = try full.update(alloc, &sim);
        for (incremental.bytes(), full.bytes(), Mesh.capacity(&sim)) |a, b, cap| {
            try std.testing.expectEqual(cap, a.len);
            try std.testing.expectEqualSlices(u8, a, b);
        }
    }
}
