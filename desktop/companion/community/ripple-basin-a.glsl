// SPDX-License-Identifier: GPL-3.0-only
void mainImage(out vec4 c, in vec2 px) {
    vec2 uv = px / iResolution.xy;
    vec2 p = centered(px);
    vec2 d = 2.0 / iResolution.xy;
    vec2 h = iFrame == 0 ? vec2(0.0) : texture(iChannel0,uv).xy;
    float old = h.x;
    float next = 0.0;
    if (iFrame > 0) {
        float lap = texture(iChannel0,uv+vec2(d.x,0)).x + texture(iChannel0,uv-vec2(d.x,0)).x
                  + texture(iChannel0,uv+vec2(0,d.y)).x + texture(iChannel0,uv-vec2(0,d.y)).x - 4.0*old;
        // Finite-difference wave equation with edge damping and two emitters.
        float edge = min(min(uv.x,1.0-uv.x),min(uv.y,1.0-uv.y));
        next = (1.992*old - 0.992*h.y + 0.30*lap) * mix(0.87,1.0,smoothstep(0.0,0.08,edge));
    }
    float t = iTime;
    vec2 a = p - 0.50*vec2(cos(t*0.65),sin(t*0.53));
    vec2 b = p + 0.57*vec2(cos(t*0.39+0.8),sin(t*0.52+0.5));
    float audio = reaction();
    float source = exp(-440.0*dot(a,a))*sin(t*20.0) + exp(-480.0*dot(b,b))*sin(t*24.0+1.5);
    float shock = iFrame == 0 ? 0.10*sin(24.0*length(p))*exp(-3.5*dot(p,p)) : 0.0;
    c = vec4(clamp(next+shock+source*(0.025+0.035*audio),-1.0,1.0),old,0.0,1.0);
}
