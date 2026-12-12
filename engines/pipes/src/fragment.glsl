#version 330 core
    // SPDX-License-Identifier: GPL-3.0-only
    in vec3 N, base;
    uniform vec2 resolution;
    uniform float removal;
    out vec4 pixel;
    void main(){
      if(removal>0.0){
        vec2 tile=floor(gl_FragCoord.xy/resolution*vec2(59,44));
        if(fract(sin(dot(tile,vec2(24.73,61.17)))*9231.7)<removal) discard;
      }
      vec3 n=normalize(N), l=normalize(vec3(3,3,5));
      vec3 h=normalize(l+vec3(0,0,1));
      float lambert=max(0.0,dot(l,n));
      float shine=lambert>0.0 ? pow(max(0.0,dot(n,h)),32.0) : 0.0;
      pixel=vec4(base*(0.2+lambert)+vec3(.35,.32,.28)*shine,1);
    }
