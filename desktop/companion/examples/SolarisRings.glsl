// Solaris Rings — an original RunePaper screensaver. SPDX-License-Identifier: GPL-3.0-only
const vec3 jade = vec3(149,236,212)/255.0;
const vec3 ivory = vec3(1.0,0.91,0.76);

// Unproject the ellipse onto its tilted plane. Divide the radial error
// by its screen gradient to keep the rounded rim a constant thickness.
void rotor(vec2 p, float px, float radius, float roll, float tilt, float phase,
           inout vec3 back, inout vec4 front) {
    vec2 axis = vec2(cos(roll),sin(roll));
    vec2 side = vec2(-axis.y,axis.x);
    vec2 q = vec2(dot(p,axis),dot(p,side)/tilt);
    float r = length(q);
    vec2 n = q/max(r,0.0001);
    float d = (r-radius)/max(length(vec2(n.x,n.y/tilt)),0.001);
    if (abs(d)>0.18) return;
    float z = n.y*sqrt(1.0-tilt*tilt);
    float light = smoothstep(-0.95,0.85,z);
    float w = 0.013+0.006*tilt;
    float u = d/w;
    float aa = 0.65*px;
    float body = 1.0-smoothstep(w-aa,w+aa,abs(d));
    vec2 hand = vec2(cos(phase),sin(phase));
    vec2 bead = radius*(axis*hand.x+side*hand.y*tilt);
    float b = length(p-bead);
    float node = 1.0-smoothstep(0.018-aa,0.018+aa,b);
    float arc = smoothstep(0.63,0.69,dot(n,hand))*smoothstep(-0.01,0.02,dot(n,vec2(hand.y,-hand.x)));
    float slot = 1.0-smoothstep(0.003-aa,0.005+aa,abs(d));
    vec2 normal = axis*n.x+side*n.y;
    float lobe = dot(normal,vec2(-0.60,0.80));
    float shine = lobe*lobe;
    float glint = shine*shine*shine*shine;
    float bevel = exp(-55.0*(u+0.62)*(u+0.62))+0.62*exp(-70.0*(u-0.77)*(u-0.77));
    float satin = 0.26+0.36*shine+0.27*glint+0.39*bevel+0.034*cos(17.0*u)*(1.0-smoothstep(1.5,3.1,17.0*px/w));
    vec3 metal = ivory*satin*(0.41+0.59*light)*(1.0-0.64*slot);
    float power = 0.65+0.35*light;
    vec3 glow = jade*jade*(arc*exp(-abs(d)*36.0)*0.44+exp(-b*38.0)*0.92)*power;
    vec3 face = mix(metal,jade*power,arc*slot);
    face = mix(face,mix(jade,ivory,0.48),node);
    float alpha = max(body,node);
    // At a crossing, the larger orbit is farther out on its hemisphere.
    if (z<0.0) back = mix(back,face,alpha)+glow;
    else front = vec4(mix(front.rgb,face,alpha)+glow,mix(front.a,1.0,alpha));
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    float px = 2.46/min(iResolution.x,iResolution.y);
    float t = 0.074*iTime;
    vec2 p = (fragCoord-0.5*iResolution.xy)*px-vec2(0.09*sin(t),0.045*sin(1.7*t));
    float r = length(p);
    vec3 col = vec3(6,13,11)/255.0 + vec3(0.018,0.077,0.068)*exp(-2.2*r*r);
    col += jade*(0.21*exp(-8.0*r)+0.79*exp(-58.0*r));
    vec4 front = vec4(0);
    if (r<1.19) {
        rotor(p,px,0.39,t*1.28+1.30,0.57+0.26*sin(t),2.7*t+3.6,col,front);
        rotor(p,px,0.59,-t*0.89-0.35,0.47+0.19*sin(1.4*t-0.4),-2.4*t+4.5,col,front);
        rotor(p,px,0.79,t*0.68+0.82,0.53+0.23*sin(t-0.5),1.85*t+1.5,col,front);
        rotor(p,px,1.00,-t*0.47+0.28,0.76+0.17*sin(0.8*t),-1.45*t+0.25,col,front);
    }
    col = col*(1.0-front.a)+front.rgb;
    vec3 excess = max(col-0.80,vec3(0));
    fragColor = vec4(min(col,vec3(0.80))+0.18*excess/(0.18+excess),1.0);
}
