// Sacred Geometry — an original RunePaper shader. SPDX-License-Identifier: GPL-3.0-only
const float PHI = 1.618033989;
const float TAU = 6.283185307;

float inlay(float d, float px) {
    return 0.84*exp(-abs(d)/(px*0.72+0.002)) + 0.24*exp(-abs(d)*42.0);
}

vec2 sector(vec2 p, float angle, float count) {
    float stepAngle = TAU/count;
    float a = (floor(angle/stepAngle+0.5))*stepAngle;
    return mat2(cos(a),-sin(a),sin(a),cos(a))*p;
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    float span = min(iResolution.x,iResolution.y), px = 2.0/span;
    vec2 p = (2.0*fragCoord-iResolution.xy)/span;
    float t = iTime;
    float audioOn = clamp(iAudioActive,0.0,1.0);
    float kick = audioOn*(0.53*iAudioBeat+0.31*iAudioImpact+0.16*iAudioBass);
    p /= 1.0+0.060*kick+0.015*sin(t*0.62);
    float r = length(p), a = atan(p.y,p.x+0.000001);
    vec3 col = mix(vec3(0.047,0.026,0.095),vec3(0.11,0.135,0.19),exp(-1.9*r*r));
    float grain = sin(p.x*284.0+sin(p.y*170.0))*sin(p.y*235.0+p.x*148.0);
    col += 0.012*vec3(1.0,0.78,0.59)*(0.5+0.5*grain);
    col += vec3(0.15,0.073,0.027)*exp(-2.3*abs(r-0.63))*(0.65+kick);
    vec3 bronze = vec3(0.65,0.32,0.11), gold = vec3(1.0,0.76,0.35);
    float radius = 0.86;
    for (int i=0; i<4; ++i) {
        float layer = float(i), direction = i%2==0 ? 1.0 : -1.0;
        float turn = direction*(0.105+0.039*layer)*t+layer*0.58;
        vec2 q = mat2(cos(turn),sin(turn),-sin(turn),cos(turn))*p;
        float count = 5.0+3.0*layer;
        vec2 wedge = sector(q,a+turn,count);
        float circle = radius*(0.51-0.06*layer);
        float petal = length(wedge-vec2(radius-circle,0))-circle;
        float polygon = wedge.x-radius*cos(3.141592654/count);
        float ring = inlay(r-radius,px)+0.54*inlay(r-radius*0.955,px);
        float petals = inlay(petal,px)*(0.46+0.21*cos(5.0*(a+turn)+layer));
        float links = inlay(polygon,px)*smoothstep(radius*0.72,radius*0.83,r);
        links *= 1.0-smoothstep(radius,radius+px*2.0,r);
        float stud = length(wedge-vec2(radius*0.948,0));
        float spark = pow(0.5+0.5*cos(count*(a+turn)+t*0.92+layer),3.0);
        float shine = 0.45+0.36*spark+0.44*kick+0.25*audioOn*iAudioMid;
        col += (ring*0.53+petals+links*0.33)*mix(bronze,gold,shine);
        col += gold*exp(-stud/(0.011+px))*(0.85+kick+audioOn*iAudioTreble);
        radius /= PHI;
    }
    float halos = pow(0.5+0.5*cos(a*12.0),12.0)*smoothstep(0.87,1.02,r)*exp(-1.65*r);
    col += gold*(0.22*halos+exp(-r*19.0)*(0.9+kick+0.42*audioOn*iAudioEnergy));
    fragColor = vec4(1.0-exp(-1.65*col),1.0);
}
