// RunePaper Kinetic Dodecahedron — an original RunePaper screensaver. SPDX-License-Identifier: GPL-3.0-only
const float phi = (1.0 + sqrt(5.0)) * 0.5;
const vec3 mint = vec3(149,236,212)/255.0;
const vec3 jade = vec3(35,126,120)/255.0;

mat3 spin(float a, float b) {
    float c = cos(a), s = sin(a), u = cos(b), v = sin(b);
    return mat3(c,s*v,-s*u, 0,u,v, s,-c*v,c*u);
}

// Orthographic ray. Store the closest projected wire and rivet separately.
void edge(vec2 p, vec3 a, vec3 b, inout vec4 best) {
    vec2 q = p-a.xy, e = b.xy-a.xy;
    float h = clamp(dot(q,e)/max(dot(e,e),1e-9),0.0,1.0);
    vec2 d = q-h*e;
    float z = mix(a.z,b.z,h);
    // Give near edges a wider footprint so the back wires pass behind.
    float r = dot(d,d)*(1.0+1.7*smoothstep(-0.1,1.2,-z));
    if (r < best.x) best.xy = vec2(r,z);
    float n = dot(q,q);
    if (n < best.z) best.zw = vec2(n,a.z);
}

vec3 cage(vec2 p, mat3 R, float px, bool inner, vec3 bg) {
    vec4 best = vec4(100.0);
    // Three cyclic folds of the coordinate axes. Each signed pole has
    // one short-axis bridge and four struts to the embedded cube.
    mat3 M = R;
    for (int axis=0; axis<3; ++axis) {
        for (int signIndex=0; signIndex<2; ++signIndex) {
            float s = float(signIndex)*2.0-1.0;
            vec3 a = M[2]*(s*phi), b = M[1]/phi;
            vec3 c = M[2]*s;
            edge(p,a+b,a-b,best);
            edge(p,a-b,c-M[1]+M[0],best);
            edge(p,c-M[1]-M[0],a-b,best);
            edge(p,c+M[1]+M[0],a+b,best);
            edge(p,c+M[1]-M[0],a+b,best);
        }
        M = mat3(M[1],M[2],M[0]);
    }
    if (inner) {
        // Clip against six opposing pairs of icosahedral face normals.
        float front = 100.0, back = -100.0;
        vec3 normal = vec3(0);
        for (int i=0; i<3; ++i) {
            for (int j=0; j<2; ++j) {
                vec3 n = M[0] + M[2]*phi*(2.0*float(j)-1.0);
                if (n.z<0.0) n = -n;
                float f = dot(p,n.xy), z = max(1e-6,n.z);
                float cap = (phi*phi-f)/z;
                if (cap<front) normal = n;
                front = min(front,cap);
                back = max(back,(-phi*phi-f)/z);
            }
            M = mat3(M[1],M[2],M[0]);
        }
        if (front>back) {
            float light = max(0.0,dot(normal,vec3(-0.28,0.42,0.15)));
            float volume = exp(-1.8*dot(p,p));
            bg = bg*0.32 + jade*(0.25+0.50*light)
               + mint*(0.23*light*light+0.43*volume+0.045*(front-back));
        }
    }
    float d = sqrt(best.x), v = sqrt(best.z);
    float lit = smoothstep(-1.15,0.95,best.y);
    float node = smoothstep(-1.5,1.1,best.w);
    float w = (inner ? 0.016 : 0.008) + 0.19*px;
    float line = 1.0-smoothstep(w-0.6*px,w+0.6*px,d);
    float dotMask = 1.0-smoothstep(2.9*w-px,2.9*w+px,v);
    vec3 tint = inner ? mint : vec3(0.93,0.97,1.0);
    bg += tint*((0.045+0.14*lit)*exp(-d/(4.0*w))
            + (0.09+0.32*node)*exp(-v/(6.0*w)));
    bg = mix(bg,tint*(0.95+0.05*lit),line*(0.23+0.77*lit));
    return mix(bg,mix(tint,vec3(1),0.65),dotMask*(0.48+0.52*node));
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    float t = iTime*0.12;
    float px = 4.8/min(iResolution.x,iResolution.y);
    vec2 p = (fragCoord-0.5*iResolution.xy)*px - vec2(0.13*sin(t),0.09*sin(1.4*t));
    float r = dot(p,p);
    float breath = sin(t*2.3);
    vec3 col = mix(vec3(7,16,13),vec3(17,28,24),exp(-0.3*r))/255.0;
    col += jade*(0.39+0.05*breath)*exp(-1.12*r);
    if (r<1.65) {
        float size = 0.506+0.022*breath;
        col = cage(p/size,spin(-t-0.63,0.36+0.3*sin(t)),px/size,true,col);
    }
    if (r<4.5) col = cage(p,spin(t+0.05,-0.66+0.33*sin(0.8*t)),px,false,col);
    vec3 excess = max(col-0.87,vec3(0));
    fragColor = vec4(min(col,vec3(0.87))+0.13*excess/(0.13+excess),1.0);
}
