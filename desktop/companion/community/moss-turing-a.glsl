// SPDX-License-Identifier: GPL-3.0-only
vec2 sampleMoss(vec2 p) { return texture(iChannel0, fract(p)).rg; }
void mainImage(out vec4 c, in vec2 px) {
    vec2 uv = px / iResolution.xy;
    vec2 p = centered(px);
    vec2 d = vec2(2.15 / min(iResolution.x, iResolution.y)) * iResolution.yx / max(iResolution.x, iResolution.y);
    vec2 pos = (p + 0.053*sin(p.yx*17.0)) * 8.4;
    vec2 cell = floor(pos);
    vec2 q = fract(pos) - vec2(0.33+0.33*hashCell(cell), 0.33+0.34*hashCell(cell.yx+9.0));
    float starter = (1.0-smoothstep(0.10,0.29,length(q))) * step(0.23,hashCell(cell+7.0));
    if (iFrame <= 1) {
        c = vec4(1.0-0.48*starter, 0.59*starter, 0.0, 1.0);
        return;
    }
    vec2 v = sampleMoss(uv);
    vec2 lap = 0.25*(sampleMoss(uv+vec2(d.x,0))+sampleMoss(uv-vec2(d.x,0))
                   +sampleMoss(uv+vec2(0,d.y))+sampleMoss(uv-vec2(0,d.y))) - v;
    float f = 0.034 + 0.004*sin(p.x*2.8+p.y*4.5) + 0.002*reaction();
    float k = 0.057 + 0.002*cos(p.y*3.4-p.x);
    float rate = v.x*v.y*v.y;
    // A low nutrient trickle keeps fine colonies alive between larger bands.
    vec2 change = vec2(-rate+f*(1.0-v.x), rate-(k+f)*v.y + starter*0.009);
    c = vec4(clamp(v + vec2(1.0, 0.47)*lap + 0.92*change, 0.0, 1.0), 0.0, 1.0);
}
