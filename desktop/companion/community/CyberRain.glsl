// Cyber Rain — an original RunePaper shader. SPDX-License-Identifier: GPL-3.0-only
float rainHash(vec2 p) {
    vec3 q=fract(vec3(p.xyx)*0.1031);
    q+=dot(q,q.yzx+33.33);
    return fract((q.x+q.y)*q.z);
}

float rain(vec2 p, float t, float size) {
    p.x += 0.12*p.y;
    vec2 v = p*vec2(31.0,4.7)*size;
    float x = floor(v.x);
    float speed = rainHash(vec2(x,size));
    v.y += t*(6.5+12.0*speed);
    vec2 cell = floor(v), f = fract(v);
    float h = rainHash(cell+size*8.0);
    float d = abs(f.x-0.18-0.64*speed);
    float filament = exp(-d/(0.025+fwidth(v.x))) * smoothstep(0.12,0.82,f.y);
    return filament*(1.0-smoothstep(0.85,0.97,f.y))*smoothstep(0.22,0.99,h);
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = (2.0*fragCoord-iResolution.xy)/iResolution.xy;
    float t = iTime*0.90;
    float kick = iAudioActive*(0.62*iAudioImpact+0.65*iAudioBeat+0.42*iAudioBass);
    float bright = iAudioActive*(0.4*iAudioTreble+0.35*iAudioMid);
    float y = uv.y + 0.09;
    vec3 col = vec3(0.017,0.028,0.070);
    vec3 petrol = vec3(0.08,0.58,0.92), fuchsia = vec3(0.95,0.17,0.46);
    float fog = exp(-3.1*abs(y));
    col += fog*mix(fuchsia,petrol,smoothstep(-0.77,0.81,uv.x))*0.45;
    float street = max(0.083, -y+0.08);
    vec2 r = vec2((uv.x+0.04)/(0.41+street), -0.53/street);
    float radius = length((uv-vec2(0.03,-0.70))*vec2(1.0,2.26));
    float phase = 0.5+0.5*cos(32.0*radius-5.4*t);
    float ripple = exp(-1.18*radius)*pow(phase,5.0);
    float surface = sin(41.0*r.y+5.0*sin(r.x*13.0)+4.4*t);
    float shift = (0.019+0.048*kick)*surface + (0.013+0.096*kick)*ripple;
    float pink = exp(-9.4*abs(r.x+0.49+shift));
    float blue = exp(-8.9*abs(r.x-0.52-shift));
    float streak = 0.39+0.61*rainHash(vec2(floor(r.y*29.0 - t*5.0),floor(r.x*17.0)));
    vec3 reflection = (petrol*blue+fuchsia*pink)*(0.7+0.56*streak)*(1.05+0.60*kick);
    col += smoothstep(-0.015,0.10,-y)*(reflection+petrol*ripple*(0.28+1.26*kick));
    col += petrol*rain(uv,t,1.24)*(0.48+0.80*bright) + mix(petrol,fuchsia,0.31)*rain(uv+0.13,t,0.68)*(0.86+bright);
    col *= exp(-0.24*dot(uv,uv));
    fragColor = vec4(1.0-exp(-1.85*col),1.0);
}
