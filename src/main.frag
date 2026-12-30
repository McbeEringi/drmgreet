#version 300 es
precision highp float;

// RG8 UI mask. R is glyph coverage multiplied by brightness.
// G bits 0–2: 0 empty, 1 greeting, 2 session, 3 user, 4 password,
//             5 notice, 6 startup time.
// G bit 7: the shared field panel, including the three fields.
// G bits 3–6 are reserved. Field and panel tags describe rectangular bounds.
uniform highp sampler2D ui_texture;
uniform vec2 resolution;
// Rectangles are x, y, width, height in pixels from the bottom left.
uniform vec4 focus_rect;
uniform float focus_radius;
uniform vec4 panel_rect;
uniform float panel_radius;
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
    // Panel-only pixels can contain ink that slid out of a field.
    int element = tag & 7;
    float ink = element != 0 ? ui.r : 0.0;
    float panel = (tag & 128) != 0 ? rounded_rect(pixel, panel_rect, panel_radius) : 0.0;
    bool text_box = element == 1 || element == 5 || element == 6;
    vec3 background = vec3(0.071, 0.086, 0.110) * (text_box ? 1.0 : panel);
    vec3 focus = mix(background, vec3(0.14, 0.18, 0.24), rounded_rect(pixel, focus_rect, focus_radius));
    color = vec4(mix(focus, vec3(1.0), ink), 1.0);
}
