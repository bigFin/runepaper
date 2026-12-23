// Emerald Cathedral — an original RunePaper shader. SPDX-License-Identifier: GPL-3.0-only
// Nested pointed vaults and shafts of jade light, seen from the central nave.
float border(float d, float width) {
    float aa = fwidth(d)*0.75 + 0.001;
    return 1.0-smoothstep(width-aa,width+aa,abs(d));
}

float vault(vec2 p) {
    // Two circular arcs share a high point and meet the column at a tangent.
    return p.y > 0.0 ? length(vec2(abs(p.x)+0.39,p.y))-1.39 : abs(p.x)-1.0;
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = (2.0*fragCoord-iResolution.xy)/iResolution.xy;
    float t = iTime*0.32;
    float pulse = iAudioActive*(0.52*iAudioBass+0.47*iAudioImpact+0.36*iAudioBeat);
    float mid = iAudioActive*iAudioMid;
    vec2 p = (uv-vec2(0.0,-0.14))*vec2(1.27,1.24);
    vec3 black = vec3(0.012,0.035,0.026), jade = vec3(0.28,0.64,0.43);
    vec3 lamp = vec3(0.72,0.96,0.53);
    vec3 col = black+0.12*jade*exp(-2.2*dot(p,p));
    for (int i=0; i<7; ++i) {
        float k = float(i);
        float scale = pow(0.75,k);
        vec2 v = (p-vec2(0.0,0.04*k))/vec2(scale,1.22*scale);
        float d = vault(v)*scale;
        float face = border(d,0.060*scale);
        float bevel = border(d+0.041*scale,0.010*scale);
        float lower = smoothstep(-0.71,-0.40,v.y);
        col = mix(col,black*0.50,face*lower*0.68);
        col += (jade*bevel*0.61+lamp*exp(-abs(d)/(0.069*scale))*0.30)
              *lower*(0.83+0.47*pulse)*scale;
    }
    float mist = 0.58+0.42*sin(8.2*p.y+t+1.8*sin(3.1*p.x-t*0.71));
    for (int i=-3; i<=3; ++i) {
        float k = float(i);
        float axis = k*(0.11+0.12*(1.0-uv.y))+0.019*sin(t+k);
        float beam = exp(-abs(p.x-axis)/(0.042+0.023*(1.0-uv.y)+0.020*pulse));
        float fade = exp(-0.74*abs(k))*(0.34+0.66*mist)*smoothstep(-1.17,0.64,uv.y);
        col += mix(jade,lamp,0.41+0.12*cos(k))*beam*fade*(0.90+0.93*pulse+0.59*mid);
    }
    float floorLight = exp(-5.2*abs(p.y+1.06)-1.9*abs(p.x));
    col += jade*floorLight*(0.57+0.51*pulse);
    fragColor = vec4(1.0-exp(-1.55*col),1.0);
}
