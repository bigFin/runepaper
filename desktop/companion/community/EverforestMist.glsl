// Everforest Mist — an original RunePaper shader. SPDX-License-Identifier: GPL-3.0-only
float forestHash(float n) { return fract(sin(n*127.1)*43758.5453); }

float fogNoise(vec2 p) {
    vec2 c = floor(p), f = fract(p);
    f = f*f*(3.0-2.0*f);
    float i = c.x+79.0*c.y;
    return mix(mix(forestHash(i),forestHash(i+1.0),f.x),
               mix(forestHash(i+79.0),forestHash(i+80.0),f.x),f.y);
}

float pine(vec2 p, float h, float seed, float px) {
    float y = p.y/h;
    float needle = (forestHash(seed+floor(y*10.0))*0.08+0.92);
    float bough = 0.9-0.48*fract(y*8.0+0.42);
    float width = h*(0.26*(1.0-y)*bough*needle+0.016);
    float canopy = max(abs(p.x+y*h*0.035*sin(seed))-width,
                       max(p.y-h,0.1*h-p.y));
    float trunk = max(abs(p.x)-0.022*h,max(-0.04*h-p.y,p.y-0.28*h));
    return 1.0-smoothstep(-px,px,min(canopy,trunk));
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    float span = min(iResolution.x,iResolution.y), px = 2.0/span;
    vec2 p = (2.0*fragCoord-iResolution.xy)/span;
    float y = (2.0*fragCoord.y-iResolution.y)/iResolution.y;
    float t = iTime;
    float audioOn = clamp(iAudioActive,0.0,1.0);
    float bloom = audioOn*(0.43*iAudioBass+0.29*iAudioMid+0.18*iAudioBeat+0.1*iAudioImpact);
    vec3 slate = vec3(45,53,59)/255.0, moss = vec3(131,192,146)/255.0;
    vec3 fern = vec3(167,192,128)/255.0, gold = vec3(219,188,127)/255.0;
    float dawn = exp(-0.7*dot(vec2(p.x+0.33,y-0.22),vec2(p.x+0.33,y-0.22)));
    vec3 col = mix(slate*0.72,mix(moss,gold,0.29),0.82*dawn);
    for (int i=0; i<5; ++i) {
        float d = float(i), freq = 7.0-0.93*d;
        float ridge = -0.01-0.21*d+0.115*sin(p.x*1.7+d*1.6)+0.05*cos(p.x*3.4-d);
        vec2 pp = vec2(p.x+t*(0.006+0.004*d),p.y-ridge*iResolution.y/span);
        float tile = floor(pp.x*freq+0.5);
        float grove = 0.0;
        for (int j=-1; j<=1; ++j) {
            float cell = tile+float(j), seed = cell+23.0*d;
            float center = (cell+0.58*(forestHash(seed+17.0)-0.5))/freq;
            float height = (0.23+0.12*d)*(0.55+forestHash(seed+5.0));
            grove = max(grove,pine(vec2(pp.x-center,pp.y+0.08*sin(cell+d)),height,seed,px));
        }
        float ground = 1.0-smoothstep(-0.04,0.015,pp.y);
        vec3 trees = mix(slate*0.36,moss*0.77,0.62-0.14*d);
        col = mix(col,trees,max(grove,ground)*(0.68+0.077*d));
        vec2 uv = vec2(p.x*1.7-t*(0.065+0.017*d),pp.y*7.0+d*13.0);
        float fog = 0.65*fogNoise(uv)+0.35*fogNoise(uv*2.38+2.0);
        float sheet = 0.36*exp(-abs(pp.y-0.085-0.16*fog)*4.5)*smoothstep(0.12,0.85,fog);
        col = mix(col,mix(moss,fern,0.48),sheet*(1.0+0.26*audioOn*iAudioEnergy));
    }
    for (int j=0; j<2; ++j) {
        vec2 q = p*(4.0+float(j)*2.8)+vec2(7*j,4*j);
        vec2 cell = floor(q);
        float k = cell.x+cell.y*131.0;
        vec2 mote = 0.5+0.26*sin(vec2(0.44,0.62)*t+vec2(forestHash(k),forestHash(k+9.0))*6.283);
        float r = length(fract(q)-mote);
        float pulse = pow(0.5+0.5*sin(k*0.93+t*(0.9+0.4*audioOn*iAudioTreble)),3.0);
        float light = exp(-r*r/0.0011)+0.23*exp(-r*14.0);
        col += gold*light*(0.12+0.65*pulse+bloom)*smoothstep(0.62,0.95,forestHash(k+41.0));
    }
    fragColor = vec4(col*(0.91+0.09*exp(-0.24*p.x*p.x)),1.0);
}
