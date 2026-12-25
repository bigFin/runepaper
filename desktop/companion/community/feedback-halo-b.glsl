// SPDX-License-Identifier: GPL-3.0-only
// A small, separable-looking halo with two tap radii. The final pass keeps
// the sharp simulation in A and lights it with this softer neighborhood.
void mainImage(out vec4 c, in vec2 px) {
    vec2 uv = px / iResolution.xy;
    float radius = min(iResolution.x, iResolution.y) * (0.024 + reaction()*0.006);
    vec2 d = max(radius, 1.0) / iResolution.xy;
    vec3 v = abs(texture(iChannel0,uv).rgb) * 0.20;
    v += 0.12 * (abs(texture(iChannel0,uv+vec2(d.x,0)).rgb) + abs(texture(iChannel0,uv-vec2(d.x,0)).rgb)
                + abs(texture(iChannel0,uv+vec2(0,d.y)).rgb) + abs(texture(iChannel0,uv-vec2(0,d.y)).rgb));
    v += 0.08 * (abs(texture(iChannel0,uv+vec2(d.x,d.y)).rgb) + abs(texture(iChannel0,uv-vec2(d.x,d.y)).rgb)
                + abs(texture(iChannel0,uv+vec2(d.x,-d.y)).rgb) + abs(texture(iChannel0,uv+vec2(-d.x,d.y)).rgb));
    c = vec4(v,1.0);
}
