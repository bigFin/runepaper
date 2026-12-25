// SPDX-License-Identifier: GPL-3.0-only
void mainImage(out vec4 c, in vec2 px) {
    vec2 p = centered(px);
    vec2 dye = texture(iChannel0, px / iResolution.xy).rg;
    vec3 paper = mix(vec3(0.037,0.065,0.069), vec3(0.13,0.20,0.19), exp(-0.9*dot(p,p)));
    vec3 color = mix(paper, vec3(0.35,0.77,0.64), 1.0-exp(-dye.x*1.7));
    color = mix(color, vec3(0.91,0.71,0.44), 1.0-exp(-dye.y*1.4));
    color += 0.09 * vec3(0.7,1.0,0.87)*pow(max(dye.x,dye.y),0.45)*(0.45+reaction());
    color += 0.081*vec3(0.36,0.78,0.69)*max(texture(iChannel1, px/iResolution.xy).r-dye.x,0.0);
    c = vec4(color + grain(px), 1.0);
}
