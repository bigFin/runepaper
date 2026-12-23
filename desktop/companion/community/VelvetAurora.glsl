// Velvet Aurora — an original RunePaper shader. SPDX-License-Identifier: GPL-3.0-only
vec3 starSeed(vec2 cell) {
    vec3 h = fract(cell.xyx*vec3(0.119,0.171,0.139));
    h += dot(h,h.yzx+21.63);
    return fract((h.xxy+h.yzz)*h.zyx);
}

vec3 curtain(vec2 p, vec2 uv, float t, float layer, float px, float bass, float mid, float treble) {
    // A vertical fall, warped around a horizontal ribbon hanging at its top.
    // Fractional height frames the drape on tall outputs; folds use square pixels.
    float x = p.x+0.19*sin(p.x*1.4+layer*1.8+t*0.39)+0.13*uv.y;
    float ribbon = 0.10+0.28*layer+0.19*sin(x*2.4-layer*2.6+t*0.26);
    ribbon += (0.09+0.08*bass)*sin(x*4.75+layer+t*0.34)-0.11*cos(x*0.91-layer);
    float fall = ribbon-uv.y;
    float fibers = (x+0.13*pow(max(fall,0.0),1.4))*33.0+1.6*sin(x*17.0+t*0.69)+layer*4.0;
    float folds = 0.43+0.57*pow(0.5+0.5*sin(fibers),2.0);
    float silk = pow(0.5+0.5*sin(fibers*2.27+0.7*cos(x*41.0)),5.0);
    silk *= 1.0-smoothstep(0.86,2.6,fwidth(fibers));
    float hem = exp(-abs(fall)/(0.027+px));
    float wisps = smoothstep(-0.035,0.041,fall)*exp(-max(fall,0.0)*(2.6+0.55*cos(x*6.8)));
    wisps *= 0.72+0.28*cos(x*9.0+fall*12.0-t*0.99);
    float body = folds*wisps*(0.55+mid*0.49)+silk*wisps*(0.29+0.52*treble);
    vec3 aurora = mix(vec3(0.115,0.91,0.43),vec3(0.36,0.25,0.98),smoothstep(0.01,0.57,fall));
    aurora = mix(aurora,vec3(0.26,0.79,0.98),0.24+0.23*cos(x*4.3+layer));
    return aurora*(body+0.66*hem*(folds+0.15*bass)+0.14*exp(-abs(fall)*5.3));
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    float span = min(iResolution.x,iResolution.y), px = 2.0/span;
    vec2 p = (2.0*fragCoord-iResolution.xy)/span;
    vec2 uv = 2.0*fragCoord/iResolution.xy-1.0;
    float t = iTime;
    float audioOn = clamp(iAudioActive,0.0,1.0);
    float bass = audioOn*iAudioBass, mid = audioOn*iAudioMid, treble = audioOn*iAudioTreble;
    float flash = audioOn*(0.43*iAudioBeat+0.34*iAudioImpact+0.23*iAudioEnergy);
    vec3 col = mix(vec3(0.012,0.018,0.063),vec3(0.045,0.068,0.15),exp(-1.4*dot(uv,uv)));
    for (int i=0; i<2; ++i) {
        float frequency = 14.0+24.0*float(i);
        vec2 q = p*frequency+8.5*float(i);
        vec3 seed = starSeed(floor(q));
        vec2 d = fract(q)-0.18-0.64*seed.xy;
        float r2 = dot(d,d);
        float size = frequency*(0.003+0.31*px);
        float flicker = 0.63+0.37*sin(t*1.26+seed.x*6.28);
        col += mix(vec3(0.48,0.65,1.0),vec3(0.93,0.89,0.71),seed.y)*exp(-r2/(size*size))
               *smoothstep(0.54,0.95,seed.z)*flicker*(0.49+0.22*treble);
    }
    vec3 light = 0.45*curtain(p,uv,t+2.8,1.5,px,bass,mid,treble)
               + 0.83*curtain(p,uv,t,0.25,px,bass,mid,treble)
               + 0.29*curtain(-p*vec2(0.88,-1.0),uv,-t*0.64,-0.69,px,bass,mid,treble);
    col += light*(0.87+0.37*flash)*(0.66+0.34*exp(-0.26*p.x*p.x));
    col += vec3(0.023,0.028,0.088)*exp(-5.4*abs(uv.y+0.78));
    fragColor = vec4(1.0-exp(-1.65*col),1.0);
}
