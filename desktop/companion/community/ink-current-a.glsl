// SPDX-License-Identifier: GPL-3.0-only
void mainImage(out vec4 c, in vec2 px) {
    vec2 p = centered(px);
    float t = iTime * 0.23;
    float audio = reaction();
    // Rotate the gradient of a moving stream function to get a curl field.
    vec2 g = vec2(2.4 * cos(2.4*p.x+t)*sin(2.1*p.y-t),
                  2.1 * sin(2.4*p.x+t)*cos(2.1*p.y-t));
    g += 1.25 * cos(3.8*p.x+2.7*p.y+t*0.82) * vec2(0.81, 0.58);
    vec2 flow = vec2(g.y, -g.x);
    float dt = clamp(iTimeDelta, 0.002, 0.04);
    vec2 uv = (px - flow * (0.10+audio*0.12)*dt*min(iResolution.x,iResolution.y)) / iResolution.xy;
    vec2 dye = iFrame == 0 ? vec2(0.0) : texture(iChannel0, fract(uv)).rg * exp(-dt*0.60);
    vec2 a = vec2(0.56*cos(t*1.7), 0.48*sin(t*1.3));
    vec2 b = vec2(-0.69*cos(t*1.2), -0.49*sin(t*1.9));
    float reed = 0.55 + 0.45*cos(p.y*28.0 + 3.4*sin(p.x*9.0+t));
    vec2 deposit = vec2(exp(-15.0*dot(p-a,p-a)), exp(-20.0*dot(p-b,p-b)));
    if (iFrame == 0) dye = deposit * reed * 0.75;
    c = vec4(min(dye + deposit * reed * dt * (3.6+3.0*audio), 1.5), 0.0, 1.0);
}
