// SPDX-License-Identifier: GPL-3.0-only
vec2 orbit(float t, float n) {
    float a = t*(0.48+n*0.035) + n*2.399963;
    return vec2(cos(a)*(.72+.36*cos(t*.23+n)), sin(a)*(.54+.21*sin(t*.31+n)))
         + .17*vec2(cos(2.0*a+n), sin(3.0*a+n));
}
void mainImage(out vec4 c, in vec2 px) {
    vec2 p = centered(px);
    float t = iTime + 3.0;
    float audio = reaction();
    float dt = clamp(iTimeDelta, 0.004, 0.05);
    vec3 prior = iFrame == 0 ? vec3(0.0) : texture(iChannel0, px / iResolution.xy).rgb * exp(-dt*0.96);
    vec3 mark = vec3(0.0);
    for (int i=0; i<10; ++i) {
        float n = float(i);
        vec2 a = orbit(t-dt, n), b = orbit(t, n), d = b-a, e = p-a;
        vec2 delta = e - d*clamp(dot(e,d)/max(dot(d,d),1e-7),0.0,1.0);
        float r2 = dot(delta,delta);
        vec3 hue = mix(vec3(0.24,0.80,0.63),vec3(1.0,0.48,0.24),0.5+0.5*sin(n*1.51+t*0.28));
        mark += hue * (0.64*exp(-r2*4200.0) + 0.19*exp(-r2*420.0));
    }
    c = vec4(min(prior + mark*(0.54+0.46*audio), 5.0), 1.0);
}
