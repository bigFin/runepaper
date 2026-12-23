// Prism Caustics — an original RunePaper shader. SPDX-License-Identifier: GPL-3.0-only
vec2 facet(vec2 cell) {
    vec3 q = fract(vec3(cell.xyx)*vec3(0.109,0.135,0.097));
    q += dot(q,q.yzx+31.32);
    return fract((q.xx+q.yz)*q.zy);
}

// Bisect the closest moving sites analytically. Using their separation keeps
// the caustic width steady even as adjacent cells expand and contract.
float refractWeb(vec2 p, float t, float mid, out vec2 nearest) {
    vec2 cell = floor(p), f = fract(p);
    float best = 10.0;
    vec2 bestCell = vec2(0);
    nearest = vec2(0);
    for (int j=-1; j<=1; ++j) for (int i=-1; i<=1; ++i) {
        vec2 offset = vec2(i,j), seed = facet(cell+offset);
        vec2 site = offset+0.5+(0.24+0.045*mid)*sin(seed*6.283+t)-f;
        float r2 = dot(site,site);
        if (r2 < best) { best = r2; nearest = site; bestCell = offset; }
    }
    float seam = 10.0;
    for (int j=-2; j<=2; ++j) for (int i=-2; i<=2; ++i) {
        vec2 offset = bestCell+vec2(i,j);
        if (i==0 && j==0) continue;
        vec2 site = offset+0.5+(0.24+0.045*mid)*sin(facet(cell+offset)*6.283+t)-f;
        seam = min(seam,dot(0.5*(site+nearest),normalize(site-nearest)));
    }
    return max(seam,0.0);
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    float span = min(iResolution.x,iResolution.y);
    vec2 p = (2.0*fragCoord-iResolution.xy)/span;
    vec2 uv = 2.0*fragCoord/iResolution.xy-1.0;
    float t = iTime;
    float audioOn = clamp(iAudioActive,0.0,1.0);
    float mid = audioOn*iAudioMid, treble = audioOn*iAudioTreble;
    float swell = audioOn*(0.36*iAudioBeat+0.30*iAudioBass+0.19*iAudioImpact+0.15*iAudioEnergy);
    vec2 warp = vec2(sin(3.6*p.y+t*0.46),cos(3.1*p.x-t*0.39));
    vec2 dirA, dirB;
    float a = refractWeb((4.0+0.23*swell)*p+0.43*warp,t*0.69,mid,dirA);
    float b = refractWeb(7.3*mat2(0.8,-0.6,0.6,0.8)*p+0.42*warp+3.0,-t*0.46,mid,dirB);
    float width = 0.014+4.0/span+0.009*treble;
    float fringe = exp(-abs(a-0.055-0.026*treble)/(width*1.8));
    float ray = exp(-a/width), shimmer = exp(-b/(0.015+7.0/span));
    float focus = 0.48+0.44*exp(-1.35*dot(uv-vec2(-0.38,0.33),uv-vec2(-0.38,0.33)));
    float currents = 0.5+0.5*sin(3.7*p.x+4.3*p.y+1.7*sin(t*0.48+p.y));
    vec3 fringeColor = mix(vec3(0.53,0.19,0.88),vec3(0.99,0.50,0.18),smoothstep(-0.3,0.38,dirA.x));
    vec3 col = vec3(0.014,0.06,0.145)+vec3(0.023,0.19,0.21)*focus*(0.35+0.55*currents);
    col += focus*(vec3(0.42,0.99,0.87)*ray*(1.0+0.63*mid)
           + fringeColor*fringe*(0.35+0.64*treble)+vec3(0.12,0.59,0.98)*shimmer*(0.42+0.36*swell));
    col += vec3(0.32,0.72,0.79)*exp(-a*6.0)*exp(-b*5.0)*focus;
    fragColor = vec4(1.0-exp(-1.55*col),1.0);
}
