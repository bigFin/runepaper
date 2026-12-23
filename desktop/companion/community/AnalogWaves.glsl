// Analog Waves — an original RunePaper shader. SPDX-License-Identifier: GPL-3.0-only
// A phosphor instrument: razor-thin traces on a satin face, with persistence ghosts.
float reticle(vec2 p, float spacing) {
    vec2 d = abs(fract(p / spacing + 0.5) - 0.5) * spacing;
    vec2 aa = fwidth(p);
    vec2 ink = 1.0 - smoothstep(vec2(0.0), aa * 1.4, d);
    return max(ink.x, ink.y);
}

float trace(float x, float t, float k, vec3 band) {
    float env = 0.66 + 0.34 * cos(3.6*x - t + k);
    return 0.12*(k-2.5) + env * (0.17 + 0.17*band.x) * sin(7.4*x - t*1.7 + k*0.65)
        + (0.044 + 0.095*band.y)*sin(14.1*x + t*0.91 + k*0.91)
        + (0.010 + 0.046*band.z)*sin(31.8*x - 2.1*t + k*1.4);
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 p = (2.0*fragCoord - iResolution.xy) / iResolution.xy;
    float t = iTime*0.83;
    vec3 band = iAudioActive*vec3(iAudioBass, iAudioMid, iAudioTreble);
    float light = 0.8 + 0.50*iAudioActive*iAudioEnergy;
    vec2 glass = p * vec2(iResolution.x/iResolution.y, 1.0);
    float vignette = exp(-0.46*dot(p,p));
    vec3 col = vec3(0.014, 0.031, 0.039) + vignette*vec3(0.025, 0.13, 0.16);
    col += vignette*vec3(0.047, 0.10, 0.11)*(0.26*reticle(glass,0.071)+0.55*reticle(glass,0.355));
    for (int i = 0; i < 6; ++i) {
        float k = float(i);
        vec3 ink = mix(vec3(0.14,0.92,0.86), vec3(1.0,0.49,0.14), smoothstep(1.0,5.0,k));
        float y = p.y - trace(p.x,t,k,band);
        float aa = 0.003 + fwidth(y)*0.66;
        float ghost = abs(p.y - trace(p.x,t-0.21,k,band));
        float focus = (0.31 + 0.48*exp(-0.53*float(abs(i-3))))*light;
        col += ink*focus*(0.67*exp(-abs(y)/(0.056+0.040*band.x))
                          + 1.16*exp(-abs(y)/aa) + 0.16*exp(-ghost/(0.008+aa)));
    }
    float sweep = exp(-18.0*abs(p.x - 1.08*sin(t*0.51)));
    col *= vignette*(1.0+0.18*sweep)*(0.96+0.04*cos(fragCoord.y*2.094));
    fragColor = vec4(1.0-exp(-1.35*col), 1.0);
}
