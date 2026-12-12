// Deep Parallax Starfield & Nebula Drift — an original RunePaper screensaver. SPDX-License-Identifier: GPL-3.0-only
vec3 seeds(vec2 cell) {
    vec3 p = fract(cell.xyx*vec3(0.1731,0.2173,0.1937));
    p += dot(p,p.yzx+25.73);
    return fract((p.xxy+p.yzz)*p.zyx);
}

float mist(vec2 p) {
    vec2 cell = floor(p), f = fract(p);
    f = f*f*(3.0-2.0*f);
    vec4 v = vec4(seeds(cell).x,seeds(cell+vec2(1,0)).x,
                  seeds(cell+vec2(0,1)).x,seeds(cell+1.0).x);
    return mix(mix(v.x,v.y,f.x),mix(v.z,v.w,f.x),f.y);
}

float veil(vec2 p) {
    float n = 0.0, weight = 0.52;
    for (int i=0; i<5; ++i) {
        n += weight*mist(p);
        p = mat2(1.73,1.21,-1.21,1.73)*p+3.4;
        weight *= 0.53;
    }
    return n;
}

// One inset star per cell; keep the halo inside its own tile.
vec3 sky(vec2 p, float frequency, float size, float gain, float px) {
    vec2 grid = p*frequency;
    vec3 s = seeds(floor(grid));
    vec2 d = abs(fract(grid)-0.19-0.62*s.xy);
    float r2 = dot(d,d);
    float energy = s.z*s.z*s.z;
    float width = frequency*sqrt(px*px*0.36+size*size*(0.27+energy));
    float point = exp(-r2/(width*width));
    float temp = fract(s.x*23.3+s.y*17.1);
    vec3 hue = mix(vec3(0.66,0.81,1),vec3(0.83,1,0.94),smoothstep(0.25,0.65,temp));
    hue = mix(hue,vec3(1,0.84,0.61),smoothstep(0.68,0.93,temp));
    float halo = 0.0;
    if (frequency<10.0) {
        float r = sqrt(r2);
        halo = (0.41*exp(-r*45.0)+0.38*exp(-min(d.x,d.y)*240.0-r*22.0))
             * (1.0-smoothstep(0.13,0.19,r))*energy;
    }
    return gain*(0.12+0.88*energy)*(point*hue+halo*hue*hue);
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    float px = 1.0/iResolution.y;
    vec2 p = (fragCoord-0.5*iResolution.xy)*px;
    vec2 camera = vec2(iTime*0.0035,0.063*sin(iTime*0.037));
    vec2 q = p+camera*0.28;
    q.y -= p.x*0.36;
    float gas = veil(q*3.2+vec2(6.7,3.2));
    float dust = veil(q*7.3+vec2(gas*1.7,gas*2.6)-camera*0.6);
    float band = q.y+0.42*(gas-0.5);
    float cloud = exp(-14.0*band*band)*smoothstep(0.26,0.80,gas*0.55+dust*0.65);
    vec3 col = vec3(0.009,0.021,0.038);
    col += mix(vec3(0.045,0.096,0.22),vec3(0.052,0.30,0.234),
               smoothstep(0.34,0.72,gas))*cloud*(0.43+0.8*dust);
    col += sky(p+camera*0.48,49.0,0.00048,0.39,px);
    col += sky(p+camera*0.83,29.0,0.00074,0.68,px);
    col += sky(p+camera*1.42,14.0,0.00112,0.93,px);
    col += sky(p+camera*2.05,6.0,0.00162,1.42,px);
    fragColor = vec4(col/(1.0+0.36*col*col),1.0);
}
