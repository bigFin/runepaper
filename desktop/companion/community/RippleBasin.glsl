// SPDX-License-Identifier: GPL-3.0-only
void mainImage(out vec4 c, in vec2 px) {
    vec2 p = centered(px);
    vec2 uv = px/iResolution.xy;
    vec2 d = 3.0/iResolution.xy;
    float h = texture(iChannel0,uv).x;
    float dx = texture(iChannel0,uv+vec2(d.x,0)).x-texture(iChannel0,uv-vec2(d.x,0)).x;
    float dy = texture(iChannel0,uv+vec2(0,d.y)).x-texture(iChannel0,uv-vec2(0,d.y)).x;
    vec3 n = normalize(vec3(-dx*16.0,-dy*16.0,1.0));
    float sky = clamp(dot(n,normalize(vec3(-0.5,0.55,0.62))),0.0,1.0);
    float sheen = pow(sky,7.0) + 0.18*clamp(7.0*h,-0.45,1.0);
    vec3 water = mix(vec3(0.046,0.12,0.14),vec3(0.36,0.66,0.51),clamp(0.16+sheen,0.0,1.0));
    water += vec3(0.34,0.22,0.09)*pow(sky,22.0)*(1.0+reaction());
    water += vec3(0.23,0.34,0.26)*texture(iChannel1,uv).x;
    c = vec4(water*(0.60+0.4*exp(-0.50*dot(p,p)))+grain(px)*0.6,1.0);
}
