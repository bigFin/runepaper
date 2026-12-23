// Bioluminescent Reef — an original RunePaper shader. SPDX-License-Identifier: GPL-3.0-only
vec2 reefHash(vec2 p) {
    return fract(sin(vec2(dot(p,vec2(39.1,27.9)),dot(p,vec2(72.5,58.3))))*25164.675);
}

vec3 jelly(vec2 p, float t, float phase, float px, float kick, float energy, float treble) {
    float flutter = sin(t*0.86+phase)+0.62*kick;
    p.x /= 1.0-0.095*flutter;
    p.y *= 1.0-0.15*flutter;
    float rr = length(vec2(p.x,p.y*1.55));
    float canopy = rr-0.420;
    float lip = p.y+0.035+0.08*p.x*p.x;
    float bell = 1.0-smoothstep(-px,px,max(canopy,-lip));
    float ribs = pow(0.5+0.5*cos(18.0*atan(p.y*1.55+0.04, p.x+0.00001)+0.55*sin(t)),5.0);
    float skin = exp(-abs(canopy)*25.0)*smoothstep(-0.024,0.024,lip);
    float rim = exp(-abs(lip)*64.0)*(1.0-smoothstep(0.40,0.445,abs(p.x)));
    float tissue = 0.33*exp(-16.0*dot(p-vec2(0,0.03),p-vec2(0,0.03)))+0.19*ribs;
    float tendrils = 0.0, packets = 0.0;
    float depth = -p.y-0.018;
    for (int j=0; j<9; ++j) {
        float id = float(j)-4.0;
        float strand = id*0.072*(1.0-0.72*max(depth,0.0));
        strand += (0.014+0.082*max(depth,0.0))*sin(depth*13.0-t*1.7+phase+id*0.54);
        strand += 0.095*depth*depth*sin(6.1*depth-t+id);
        float d = abs(p.x-strand);
        float len = 0.56+0.26*cos(id*0.51+0.5*phase);
        float taper = smoothstep(-0.025,0.06,depth)*(1.0-smoothstep(len*0.63,len,depth));
        float filament = exp(-d/(0.002+px*0.6))+0.18*exp(-d*42.0);
        tendrils += filament*taper;
        packets += filament*taper*pow(0.5+0.5*cos(depth*26.0-t*3.4+1.6*id),10.0);
    }
    vec3 cyan = vec3(0.21,0.96,0.85), orchid = vec3(0.69,0.24,1.0);
    vec3 tint = mix(cyan,orchid,0.5+0.44*sin(phase+p.x*4.0-p.y*2.0));
    return tint*((0.63+0.45*energy)*bell*tissue+0.64*skin+0.78*rim+0.36*tendrils)
        + mix(tint,vec3(0.85,0.99,1.0),0.69)*(0.28+0.45*treble)*packets;
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    float span = min(iResolution.x,iResolution.y), px = 2.0/span;
    vec2 p = (2.0*fragCoord-iResolution.xy)/span;
    vec2 uv = 2.0*fragCoord/iResolution.xy-1.0;
    float t = iTime;
    float audioOn = clamp(iAudioActive,0.0,1.0);
    float energy = audioOn*iAudioEnergy, treble = audioOn*iAudioTreble;
    float kick = audioOn*(0.43*iAudioBeat+0.32*iAudioBass+0.25*iAudioImpact);
    vec3 col = mix(vec3(0.009,0.017,0.071),vec3(0.024,0.22,0.30),
                   exp(-1.1*dot(uv-vec2(-0.22,0.70),uv-vec2(-0.22,0.70))));
    float rays = pow(0.5+0.5*sin(8.5*p.x/(1.7-uv.y)+0.19*t),4.0);
    col += vec3(0.022,0.085,0.09)*rays*smoothstep(-0.6,1.0,uv.y)*(1.0+energy);
    // Anchors use viewport fractions; bells and tendrils retain square pixels.
    vec2 halfSize = iResolution.xy/span;
    for (int i=0; i<4; ++i) {
        float layer = float(i), phase = 2.15*layer+0.2;
        vec2 anchor = vec2(cos(phase)*0.60,sin(phase)*0.53)*halfSize;
        anchor += vec2(sin(t*0.28+phase)*0.12,0.15+sin(t*0.46+phase)*0.12);
        float size = 0.47+0.17*layer;
        vec2 q = (p-anchor)/size;
        col += jelly(q,t,phase,px/size,kick,energy,treble)*(0.40+0.16*layer);
    }
    for (int i=0; i<2; ++i) {
        float scale = 8.0+7.0*float(i);
        vec2 q = p*scale+vec2(0.22,-0.4)*t*(1.0+float(i));
        vec2 seed = reefHash(floor(q));
        float r = length(fract(q)-0.13-0.74*seed);
        float glint = pow(0.5+0.5*sin(t*1.29+seed.x*6.28),3.0);
        col += vec3(0.25,0.78,0.98)*exp(-r*24.0)*glint*(0.44+treble+0.39*audioOn*iAudioMid);
    }
    fragColor = vec4(1.0-exp(-1.9*col),1.0);
}
