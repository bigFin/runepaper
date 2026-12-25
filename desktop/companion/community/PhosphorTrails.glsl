// SPDX-License-Identifier: GPL-3.0-only
void mainImage(out vec4 c, in vec2 px) {
    vec2 p = centered(px);
    vec3 trail = texture(iChannel0, px/iResolution.xy).rgb;
    float haze = exp(-1.05*dot(p,p));
    vec3 bg = vec3(0.027,0.044,0.058) + haze*vec3(0.056,0.057,0.070);
    vec2 stars = floor(px / 4.0);
    bg += 0.25 * step(0.998,hashCell(stars)) * exp(-12.0*dot(fract(px/4.0)-0.5,fract(px/4.0)-0.5));
    bg += (1.0-exp(-texture(iChannel1,px/iResolution.xy).rgb*0.7))*0.16;
    c = vec4(bg + (1.0-exp(-trail*(1.1+reaction()*0.65))) * 0.86 + grain(px)*0.4, 1.0);
}
