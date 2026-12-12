// Osaka Jade Silk Ribbons — an original RunePaper screensaver. SPDX-License-Identifier: GPL-3.0-only
const vec3 ivory = vec3(1.0,0.94,0.81);
const vec3 foam = vec3(146,210,202)/255.0;
const vec3 teal = vec3(0,125,104)/255.0;

// An orthographic strip twisted around its flowing spine. Signed width
// reverses the illuminated selvage when the silk turns away.
vec3 silk(vec3 bg, vec2 p, float t, float phase, float scale, float bias, float focus) {
    float x = p.x*scale;
    float wave = 3.65*x+phase+t;
    float turn = 2.95*x-phase*0.76-t*0.83;
    float y = bias + 0.145*sin(wave) + 0.064*sin(x*5.4-t+phase*1.4);
    float width = 0.174*cos(turn);
    float h = p.y-y;
    float blur = 0.0012+0.009*(1.0-focus);
    float span = sqrt(width*width+blur*blur*4.0);
    float u = h/span;
    float depth = sin(turn)*h*width/(span*span);
    float edge = abs(h-width);
    float aa = blur+0.55*fwidth(h-width);
    float body = 1.0-smoothstep(span-aa,span+aa,abs(h));
    float strand = u*11.0+0.55*sin(5.0*u+wave)+0.38*sin(8.0*x+t);
    float filaments = (1.0-smoothstep(0.0,0.18+fwidth(strand),abs(fract(strand)-0.5)))
                    * (1.0-smoothstep(0.16,0.52,fwidth(strand)));
    float glint = 0.5+0.5*sin(4.7*x+phase+depth*2.4-t);
    vec3 hue = mix(teal,foam,0.09+0.61*glint);
    vec3 rim = mix(foam,ivory,glint*glint);
    float fold = 0.5+0.5*cos(7.5*u+2.5*sin(wave)+1.6*depth);
    float sheen = fold*fold*fold;
    float strength = 0.29+0.71*focus;
    vec3 cloth = hue*(0.09+0.23*sheen+0.13*filaments*focus)
               + rim*0.12*sheen*glint;
    bg *= 1.0-0.32*body*strength;
    bg += strength*(body*cloth + hue*0.23*exp(-edge/0.043)
          + rim*(0.26*exp(-edge/(aa+0.006))+0.81*focus*exp(-edge/aa)));
    return bg;
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 p = (fragCoord-0.5*iResolution.xy)/iResolution.y;
    float t = iTime*0.135;
    p.y -= 0.115*p.x+0.035*sin(t*0.61);
    vec3 col = vec3(5,12,10)/255.0;
    col = silk(col,p,t*0.58,3.1,0.79,0.10,0.14);
    col = silk(col,p,t*0.76,5.3,1.13,-0.09,0.43);
    col = silk(col,p,t,0.4,0.94,0.05,0.94);
    col = silk(col,p,t*1.12,2.15,1.24,-0.055,1.0);
    fragColor = vec4(1.0-exp(-1.26*col),1.0);
}
