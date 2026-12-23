// Synth Grid Horizon — an original RunePaper shader. SPDX-License-Identifier: GPL-3.0-only
float skyline(vec2 p, float phase, float scale, float audio) {
    float x = p.x*scale+phase;
    float ridge = 0.51*abs(sin(x))+0.26*abs(sin(2.7*x+1.1))+0.15*abs(sin(7.1*x-0.8));
    return (0.12+0.12*audio)*ridge+0.043*abs(sin(1.63*x));
}

float gridLine(float x) {
    float footprint = max(fwidth(x),0.0001);
    float line = abs(fract(x+0.5)-0.5);
    return (1.0-smoothstep(0.025,0.025+footprint,line))*
           (1.0-smoothstep(0.18,0.55,footprint));
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    float span = min(iResolution.x,iResolution.y), px = 2.0/span;
    vec2 p = (2.0*fragCoord-iResolution.xy)/span;
    float y = (2.0*fragCoord.y-iResolution.y)/iResolution.y;
    float horizon = -0.21*iResolution.y/span;
    float dy = p.y-horizon;
    float t = iTime;
    float audioOn = clamp(iAudioActive,0.0,1.0);
    float kick = audioOn*(0.55*iAudioBass+0.25*iAudioBeat+0.2*iAudioImpact);
    float mid = audioOn*iAudioMid, treble = audioOn*iAudioTreble;
    vec3 skylineColor = vec3(0.94,0.21,0.38), neon = vec3(0.97,0.09,0.54);
    vec3 col = mix(skylineColor,vec3(0.034,0.018,0.125),smoothstep(-0.19,0.92,y));
    col += vec3(0.24,0.10,0.17)*exp(-0.69*p.x*p.x-3.8*abs(dy));
    vec2 sun = vec2(p.x,dy-0.28);
    float radius = 0.46+0.035*kick;
    float d = length(sun)-radius;
    float band = fract((sun.y+radius)*15.0);
    float stripe = mix(0.31+0.1*treble,0.98,smoothstep(-0.27,0.36,sun.y));
    float gaps = 1.0-smoothstep(stripe-px*9.0,stripe+px*9.0,band);
    vec3 sunColor = mix(vec3(1.0,0.13,0.39),vec3(1.0,0.88,0.37),smoothstep(-0.4,0.44,sun.y));
    col += 0.27*sunColor*exp(-max(d,0.0)*6.0);
    col = mix(col,sunColor,gaps*(1.0-smoothstep(-px,px,d)));
    for (int i=0; i<3; ++i) {
        float layer = float(i);
        float bandGain = i==0 ? treble : (i==1 ? mid : kick);
        float ridge = skyline(p,layer*1.9+t*(0.034+layer*0.018),4.1+layer*0.64,bandGain);
        float altitude = dy-ridge-(0.11-0.054*layer);
        vec3 rock = mix(vec3(0.28,0.063,0.25),vec3(0.066,0.013,0.12),layer*0.5);
        col = mix(col,rock,1.0-smoothstep(-px,px,altitude));
        col += neon*(0.13+0.12*bandGain)*exp(-abs(altitude)*42.0);
    }
    float depth = max(-dy,px), z = 1.27/(depth+0.024);
    float lanes = gridLine(p.x*z*1.86);
    // A moving emission envelope, separate from the perspective projection.
    float speed = t*0.72;
    float rails = gridLine(z-speed);
    float pulse = pow(0.5+0.5*cos(z*0.83-t*2.5),7.0);
    vec3 floorCol = mix(vec3(0.038,0.012,0.11),vec3(0.41,0.035,0.26),exp(-depth*6.2));
    floorCol += mix(neon,vec3(0.45,0.67,1.0),smoothstep(0.06,0.76,depth))*
                max(lanes,rails)*(0.79+0.42*kick+0.2*pulse+0.18*audioOn*iAudioEnergy);
    col = mix(col,floorCol,smoothstep(-px,px,-dy));
    col += vec3(0.54,0.13,0.31)*exp(-abs(dy)*58.0);
    fragColor = vec4(min(col,1.0),1.0);
}
