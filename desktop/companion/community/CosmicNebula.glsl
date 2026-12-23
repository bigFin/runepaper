// Cosmic Nebula — an original RunePaper shader. SPDX-License-Identifier: GPL-3.0-only
float dustHash(vec2 p) {
    vec3 q = fract(vec3(p.xyx)*vec3(0.1031,0.1099,0.1327));
    q += dot(q, q.yzx+19.19);
    return fract((q.x+q.y)*q.z);
}

float cloud(vec2 p) {
    vec2 c = floor(p), f = fract(p);
    f = f*f*(3.0-2.0*f);
    return mix(mix(dustHash(c),dustHash(c+vec2(1,0)),f.x),
               mix(dustHash(c+vec2(0,1)),dustHash(c+1.0),f.x), f.y);
}

float dust(vec2 p) {
    float a = 0.53, field = 0.0;
    for (int i = 0; i < 5; ++i) {
        field += a*cloud(p);
        p = mat2(1.63,1.17,-1.17,1.63)*p + 5.1;
        a *= 0.51;
    }
    return field;
}

vec3 stars(vec2 p, float t, float treble, float scale) {
    p *= scale;
    vec2 c = floor(p), f = fract(p);
    float seed = dustHash(c);
    vec2 star = vec2(dustHash(c+18.2),dustHash(c+73.1))*0.72+0.14;
    vec2 d = f-star;
    float glow = exp(-dot(d,d)/(0.00085+0.027*pow(seed,8.0)));
    float twinkle = 0.69+0.31*sin(t*(0.69+seed*2.3)+seed*163.0);
    vec3 hue = mix(vec3(0.43,0.66,1.0),vec3(1.0,0.79,0.57),dustHash(c-42.5));
    float crossray = exp(-42.0*min(abs(d.x),abs(d.y))-9.0*max(abs(d.x),abs(d.y)));
    return hue*smoothstep(0.77,0.96,seed)*(glow+0.36*crossray)*twinkle*(0.68+0.64*treble);
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = (2.0*fragCoord-iResolution.xy)/iResolution.xy;
    vec2 p = uv*iResolution.xy/min(iResolution.x,iResolution.y);
    float t = iTime*0.17;
    float kick = iAudioActive*(0.68*iAudioBass+0.66*iAudioImpact+0.36*iAudioBeat);
    vec2 q = mat2(0.87,-0.49,0.49,0.87)*uv;
    q.y += 0.25*sin(2.6*q.x+t) - 0.12;
    vec2 w = vec2(dust(2.0*q+t*0.17),dust(2.2*q+9.7-t*0.11));
    vec2 d = q/(1.0+0.12*kick)+0.55*(w-0.5);
    float lanes = dust(4.1*d + 1.6*dust(2.0*d+7.4));
    float plasma = smoothstep(0.22,0.78,lanes);
    float rim = exp(-2.65*abs(q.y))*(0.55+0.6*plasma);
    float core = exp(-dot(d*vec2(1.1,3.1),d*vec2(1.1,3.1)))*(0.24+0.76*plasma);
    vec3 col = vec3(0.009,0.017,0.060) + vec3(0.055,0.18,0.82)*rim*(0.40+0.92*plasma);
    col *= 0.72+0.58*smoothstep(0.20,0.67,dust(9.0*d-0.62*w));
    col += vec3(1.44,0.63,0.21)*core*core*(0.97+1.2*kick);
    col += stars(p+0.01*sin(t),t*7.0,iAudioActive*iAudioTreble,19.0)*(0.86-0.35*core);
    col += stars(p-0.02*cos(t),t*5.0,iAudioActive*iAudioTreble,39.0)*0.42;
    fragColor = vec4(1.0-exp(-1.36*col),1.0);
}
