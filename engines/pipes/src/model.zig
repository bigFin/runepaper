// SPDX-License-Identifier: GPL-3.0-only
const std = @import("std");
pub const Vec = @Vector(3, f32);
pub const Theme = enum { classic, jade };
pub const Joints = enum { classic, mixed };
const classic = [_]Vec{ .{ 0.86, 0.86, 0.9 }, .{ 0.2, 0.55, 0.95 }, .{ 0.95, 0.35, 0.3 }, .{ 0.3, 0.8, 0.4 }, .{ 0.98, 0.8, 0.1 }, .{ 0.75, 0.35, 0.9 } };
const jade = [_]Vec{ .{ 0.1, 0.84, 0.56 }, .{ 0.58, 0.96, 0.75 }, .{ 0.13, 0.62, 0.61 }, .{ 0.85, 0.79, 0.46 }, .{ 0.34, 0.77, 0.88 }, .{ 0.92, 1, 0.87 } };
const Cell = @Vector(3, i16);
const directions = [_]Cell{ .{ 1, 0, 0 }, .{ -1, 0, 0 }, .{ 0, 1, 0 }, .{ 0, -1, 0 }, .{ 0, 0, 1 }, .{ 0, 0, -1 } };
const count = 15 * 11 * 15;
// Half-extents at seven world units per cell, plus clearance for the spout.
pub const bounds = Vec{ 49 + 3, 35 + 3, 49 + 3 };
fn index(p: Cell) ?usize {
    if (@reduce(.Or, @abs(p) > @as(@Vector(3, u16), .{ 7, 5, 7 }))) return null;
    return @intCast(p[0] + 7 + 15 * (p[1] + 5) + 165 * (p[2] + 7));
}
fn cell(i: usize) Cell {
    const p: Cell = .{ @intCast(i % 15), @intCast(i / 15 % 11), @intCast(i / 165) };
    return p - Cell{ 7, 5, 7 };
}
// Independent streams keep the route invariant under style changes.
const Stream = struct {
    state: u32 = 2166136261,
    fn init(seed: u64, scene: u64, name: []const u8) Stream {
        var buf: [64]u8 = undefined;
        var r: Stream = .{};
        for (std.fmt.bufPrint(&buf, "{d}/{d}/{s}", .{ seed, scene, name }) catch unreachable) |c| r.state = (r.state ^ c) *% 16777619;
        return r;
    }
    fn pick(r: *Stream, n: usize) usize {
        r.state +%= 0x9e3779b9;
        var v = r.state;
        v = (v ^ (v >> 16)) *% 0x21f0aaad;
        v = (v ^ (v >> 15)) *% 0x735a2d97;
        return @intCast((@as(u64, v ^ (v >> 15)) * n) >> 32);
    }
};
pub const Event = struct {
    kind: enum { start, tube, elbow, ball, pot, end },
    corner: Vec,
    color: Vec,
    dir: Vec = @splat(0),
    next: Vec = @splat(0),
    trimmed: bool = false,
};
pub const Model = struct {
    seed: u64,
    theme: Theme,
    joints: Joints,
    events: [count]Event = undefined,
    len: usize = 0,
    cursor: usize = 1,
    clear: u8 = 0,
    scene: u64 = 0,

    pub fn init(seed: u64, theme: Theme, joints: Joints) Model {
        var m: Model = .{ .seed = seed, .theme = theme, .joints = joints };
        m.plan();
        return m;
    }
    fn plan(m: *Model) void {
        var walk = Stream.init(m.seed, m.scene, "walk");
        var ink = Stream.init(m.seed, m.scene, "ink");
        var joint = Stream.init(m.seed, m.scene, "joint");
        var budget = Stream.init(m.seed, m.scene, "budget");
        var colors = if (m.theme == .classic) classic else jade;
        var used = [_]bool{false} ** count;
        m.len = 0;
        m.cursor = 1;
        m.clear = 0;
        // Keep the scene dense despite shorter runs. Stop before the last
        // isolated cells turn into a long sequence of single balls.
        var pipe: usize = 0;
        while (m.len < count * 4 / 5) : (pipe += 1) {
            var remaining = 110 + budget.pick(91);
            var skip = walk.pick(count - m.len);
            var pos: Cell = undefined;
            for (used, 0..) |taken, i| {
                if (taken) continue;
                if (skip == 0) {
                    pos = cell(i);
                    break;
                }
                skip -= 1;
            }
            const available = colors.len - pipe % colors.len;
            if (available == colors.len) colors = if (m.theme == .classic) classic else jade;
            var k = ink.pick(available);
            if (available == colors.len and pipe != 0 and @reduce(.And, colors[k] == m.events[m.len - 1].color))
                k = (k + 1) % colors.len;
            const color = colors[k];
            std.mem.copyForwards(Vec, colors[k .. colors.len - 1], colors[k + 1 ..]);
            var prior: ?usize = null;
            while (true) {
                used[index(pos).?] = true;
                var options: [9]usize = undefined;
                var n: usize = 0;
                var straight = false;
                for (directions, 0..) |d, i| {
                    const dest = index(pos + d) orelse continue;
                    if (used[dest]) continue;
                    options[n] = i;
                    n += 1;
                    if (prior == i) straight = true;
                }
                if (straight) {
                    @memset(options[n..][0..3], prior.?);
                    n += 3;
                }
                const next = if (n == 0 or remaining == 0) null else options[walk.pick(n)];
                var e: Event = .{ .kind = .start, .corner = @floatFromInt(pos * @as(Cell, @splat(7))), .color = color };
                if (prior) |d| {
                    e.dir = @floatFromInt(directions[d]);
                    e.trimmed = m.events[m.len - 1].kind == .elbow;
                    e.kind = if (next == null) .end else if (next == prior) .tube else turn: {
                        e.next = @floatFromInt(directions[next.?]);
                        const r = if (m.joints == .mixed) joint.pick(100) else 100;
                        break :turn if (r == 0) .pot else if (r < 25) .ball else .elbow;
                    };
                }
                m.events[m.len] = e;
                m.len += 1;
                prior = next;
                pos += directions[next orelse break];
                remaining -= 1;
            }
        }
    }
    pub fn freezeAt(m: *Model, segments: usize) void {
        var left = segments;
        while (m.cursor < m.len and left != 0) : (m.cursor += 1) {
            if (m.events[m.cursor].kind != .start) left -= 1;
        }
    }
    pub fn step(m: *Model) void {
        if (m.cursor < m.len) {
            m.cursor += 1;
            return;
        }
        m.clear += 1;
        if (m.clear > 83) {
            m.scene +%= 1;
            m.plan();
        }
    }
};
test "run budgets produce distinct colors early and preserve the initial corner" {
    var sim = Model.init(42, .classic, .classic);
    try std.testing.expectEqual(Vec{ 49, 35, 49 }, sim.events[0].corner);
    sim.freezeAt(450);
    var starts: usize = 0;
    var run: usize = 0;
    for (sim.events[0..sim.len], 0..) |e, i| {
        if (e.kind == .start) {
            if (i != 0) try std.testing.expect(@reduce(.Or, e.color != sim.events[i - 1].color));
            if (i < sim.cursor) starts += 1;
            run = 0;
        } else {
            run += 1;
            try std.testing.expect(run <= 200);
        }
    }
    try std.testing.expect(starts >= 3);
}
test "seeded replay, lattice bounds, continuity and exclusive occupancy" {
    for ([_]u64{ 0, 2, 33, std.math.maxInt(u64) }) |seed| {
        const a = Model.init(seed, .classic, .mixed);
        const b = Model.init(seed, .classic, .mixed);
        try std.testing.expectEqual(a.len, b.len);
        var seen = [_]bool{false} ** count;
        for (a.events[0..a.len], 0..) |e, i| {
            try std.testing.expectEqualDeep(e, b.events[i]);
            const j = index(@intFromFloat(e.corner / @as(Vec, @splat(7)))) orelse return error.Bounds;
            try std.testing.expect(!seen[j]);
            seen[j] = true;
            if (e.kind != .start) try std.testing.expectEqual(a.events[i - 1].corner + e.dir * @as(Vec, @splat(7)), e.corner);
        }
    }
}
test "jade and mixed preserve route; classic turns are elbows" {
    const a = Model.init(2, .classic, .classic);
    const b = Model.init(2, .jade, .mixed);
    var pot = false;
    var ball = false;
    for (a.events[0..a.len], b.events[0..b.len]) |x, y| {
        try std.testing.expectEqual(x.corner, y.corner);
        try std.testing.expect(@reduce(.Or, x.color != y.color));
        if (y.kind == .pot or y.kind == .ball) try std.testing.expect(x.kind == .elbow);
        pot = pot or y.kind == .pot;
        ball = ball or y.kind == .ball;
    }
    try std.testing.expect(pot and ball);
}
test "freeze counts segments, exhausted scene clears and restarts" {
    var a = Model.init(2, .classic, .classic);
    a.freezeAt(1000);
    var n: usize = 0;
    for (a.events[0..a.cursor]) |e| {
        if (e.kind != .start) n += 1;
    }
    try std.testing.expectEqual(1000, n);
    a.freezeAt(9999);
    for (0..84) |_| a.step();
    try std.testing.expect(a.scene == 1 and a.cursor == 1 and a.clear == 0);
}
