#version 300 es
precision highp float;

// RG8 UI mask. R is glyph coverage multiplied by brightness.
// G bits 7–4: panel ID (0 outside; 1–15 configured in order).
// G bits 3–0: entry ID (0 panel background; 1–15 entries in panel order).
uniform highp sampler2D ui_texture;
uniform vec2 resolution;
// Monotonic seconds since process startup.
uniform float time;
// Animated focus rectangle in pixels from the bottom left.
uniform vec4 focus_rect;
uniform float focus_radius;
out vec4 color;

float rounded_rect(vec2 pixel, vec4 rect, float radius) {
    vec2 half_size = rect.zw * 0.5;
    if (min(half_size.x, half_size.y) <= 0.0) return 0.0;
    radius = min(radius, min(half_size.x, half_size.y));
    vec2 offset = abs(pixel - (rect.xy + half_size)) - (half_size - radius);
    float distance = length(max(offset, 0.0)) + min(max(offset.x, offset.y), 0.0) - radius;
    return 1.0 - smoothstep(-0.5, 0.5, distance);
}

void main() {
    vec2 pixel = gl_FragCoord.xy;
    vec2 ui = texelFetch(ui_texture, ivec2(pixel), 0).rg;
    int tag = int(round(ui.g * 255.0));
    float ink = (tag & 15) != 0 ? ui.r : 0.0;
    vec3 background = (tag >> 4) != 0 ? vec3(0.071, 0.086, 0.110) : vec3(0.0);
    vec3 focus = mix(background, vec3(0.14, 0.18, 0.24), rounded_rect(pixel, focus_rect, focus_radius));
    color = vec4(mix(focus, vec3(1.0), ink), 1.0);
}
