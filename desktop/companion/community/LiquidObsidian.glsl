// Liquid Obsidian — an original RunePaper shader. SPDX-License-Identifier: GPL-3.0-only
float relief(vec2 p, float t, float force, float bass, float mid) {
    float r = length(p-vec2(0.11,-0.18));
    float phase = 10.5*r-1.55*t-1.4*force;
    float swell = 0.11*sin(4.1*p.x+2.7*p.y+t*0.51+0.68*sin(p.y*4.0-t*0.42));
    swell += 0.072*cos(7.4*p.y-3.2*p.x+t*0.36);
    swell += (0.045+0.042*bass)*cos(phase)*exp(-0.39*r);
    swell += force*0.047*cos(phase*1.78)*exp(-1.2*abs(r-0.47-0.58*force));
    return swell+(0.024+0.02*mid)*sin(9.0*p.x+3.7*p.y-0.56*t)*sin(7.0*p.y+2.1*p.x);
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 p = (2.0*fragCoord-iResolution.xy)/min(iResolution.x,iResolution.y);
    float t = iTime;
    float audioOn = clamp(iAudioActive,0.0,1.0);
    float force = audioOn*(0.67*iAudioImpact+0.33*iAudioBeat);
    float bass = audioOn*iAudioBass, mid = audioOn*iAudioMid;
    float e = 0.004;
    float h = relief(p,t,force,bass,mid);
    float dx = relief(p+vec2(e,0),t,force,bass,mid)-h;
    float dy = relief(p+vec2(0,e),t,force,bass,mid)-h;
    vec3 n = normalize(vec3(-dx/e,-dy/e,1.0));
    vec3 v = normalize(vec3(-p*0.31+vec2(0,-0.14),1.0));
    vec3 reflected = reflect(-v,n);
    // Two long studio softboxes, plus thin-film color that shifts with angle.
    float panel = dot(reflected,normalize(vec3(0.13,0.8,0.62)));
    float rim = dot(reflected,normalize(vec3(-0.75,-0.27,0.53)));
    float spec = pow(max(panel,0.0),11.0);
    float edge = pow(max(rim,0.0),22.0);
    float facing = clamp(dot(n,v),0.0,1.0);
    vec3 prism = 0.56+0.44*cos(9.0*facing+4.3*h+mid+vec3(1.9,3.1,5.8));
    float enamel = pow(1.0-facing,2.1);
    float hairline = pow(max(panel,0.0),65.0)*(1.0+0.64*audioOn*iAudioTreble);
    vec3 col = vec3(0.014,0.024,0.041)+vec3(0.033,0.056,0.083)*(0.5+0.5*n.y);
    col += prism*(0.26*enamel+0.94*spec)+edge*vec3(0.22,0.48,0.78);
    col += vec3(0.71,0.9,1.0)*(0.47*hairline+0.045*pow(max(n.z,0.0),6.0));
    col *= (0.94+0.23*audioOn*iAudioEnergy)*(0.7+0.3*exp(-0.14*dot(p,p)));
    fragColor = vec4(pow(1.0-exp(-1.7*col),vec3(0.78)),1.0);
}
