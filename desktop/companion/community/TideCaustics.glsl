// Tide Caustics — an original RunePaper screensaver. SPDX-License-Identifier: GPL-3.0-only
// Each wave bends the next wave's coordinates. The two families of
// focusing folds travel at different speeds through the same swell.
vec2 swell(vec2 p, float t) {
    vec2 a = sin(p.yx*1.13+vec2(t,-0.78*t));
    vec2 b = sin(mat2(1.7,-1.3,1.3,1.7)*p+a+vec2(-t,t*1.4));
    vec2 c = sin(mat2(-3.7,2.1,2.1,3.7)*p+1.5*b+vec2(t*1.4,t));
    return p+0.74*a+0.34*b+0.102*c;
}

float focus(vec2 q, float t) {
    vec2 w = cos(3.15*q+vec2(t,-t)+0.74*sin(2.4*q.yx+t));
    float wave = w.x+w.y+0.45*sin(4.2*q.x-2.6*q.y+t);
    // Broaden subpixel crests where the warp compresses the wave.
    float width = 0.059+0.48*fwidth(wave);
    float fold = abs(wave);
    return 0.75*sqrt(0.059/width)*exp(-fold/width)+0.31*exp(-3.8*fold);
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = (fragCoord-0.5*iResolution.xy)/iResolution.y;
    float t = iTime*0.106;
    vec2 p = uv*vec2(6.8,9.7)/(1.0-0.53*uv.y)+vec2(0.34*t,0.14*t);
    vec2 q = swell(p,t);
    float ca = focus(q,0.71*t);
    float cb = focus(mat2(1.28,0.96,-0.96,1.28)*mix(p,q,0.72)+3.7,-0.87*t);
    float tide = 0.5+0.5*sin(1.38*q.x+0.83*q.y+sin(p.y-t)+t);
    float pool = exp(-dot(uv,uv)*2.7);
    vec3 jade = vec3(0.29,0.95,0.78);
    vec3 blue = vec3(0.20,0.26,0.68);
    vec3 water = mix(blue,jade,0.10+0.86*tide);
    vec3 col = vec3(4,10,12)/255.0;
    col += pool*(water*(0.058+ca*(0.27+0.55*tide))+mix(blue,jade,tide)*0.35*cb
                +vec3(0.63,0.96,1.0)*ca*cb);
    fragColor = vec4(col/(1.0+0.30*col*col),1.0);
}
