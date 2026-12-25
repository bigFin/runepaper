// SPDX-License-Identifier: GPL-3.0-only
float hashCell(vec2 p) {
    return fract(sin(dot(p, vec2(47.31, 81.19))) * 29311.731);
}

vec2 centered(vec2 px) {
    return (2.0 * px - iResolution.xy) / min(iResolution.x, iResolution.y);
}

float reaction() {
    return clamp(iAudioBass * 0.44 + iAudioEnergy * 0.30 + iAudioBeat * 0.18 + iAudioBarAccent * 0.08, 0.0, 1.0);
}

float grain(vec2 px) {
    return (hashCell(floor(px)) - 0.5) * 0.022;
}
