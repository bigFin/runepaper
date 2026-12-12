#version 330 core
    // SPDX-License-Identifier: GPL-3.0-only
    layout(location=0) in vec3 position;
    layout(location=1) in vec3 normal;
    layout(location=2) in vec3 color;
    uniform vec3 bounds;
    uniform float aspect;
    out vec3 N, base;
    void main(){
      // Fit the nearest face, not the center plane. The limiting axis
      // changes continuously with aspect. Near/far planes are 1 and 299.
      const float distanceToCenter=200.0;
      float depth=distanceToCenter-position.z;
      float focal=(distanceToCenter-bounds.z)/max(bounds.y,bounds.x/aspect);
      gl_Position=vec4(vec2(position.x/aspect,position.y)*focal,
                       (300.0*depth-598.0)/298.0,depth);
      N=normal;
      base=color;
    }
