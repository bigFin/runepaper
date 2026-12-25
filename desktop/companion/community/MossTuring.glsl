// SPDX-License-Identifier: GPL-3.0-only
void mainImage(out vec4 c, in vec2 px) {
    vec2 p = centered(px);
    vec2 uv = px / iResolution.xy;
    float v = texture(iChannel0,uv).y;
    float rim = v - texture(iChannel0, uv + 2.2 / iResolution.xy).y;
    float moss = smoothstep(0.020, 0.23, v);
    vec3 shade = mix(vec3(0.066,0.105,0.095), vec3(0.27,0.49,0.31), moss);
    shade = mix(shade, vec3(0.80,0.77,0.43), smoothstep(0.15,0.39,v));
    shade += vec3(0.36,0.42,0.20)*clamp(rim*3.0,-0.25,0.4);
    shade += vec3(0.16,0.26,0.11)*texture(iChannel1,uv).y;
    shade *= (0.62+0.36*exp(-0.65*dot(p,p)))*(1.0+0.17*reaction());
    c = vec4(shade+grain(px),1.0);
}
