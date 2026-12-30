#version 300 es
precision highp float;

// RG8 UI mask. R is glyph coverage multiplied by brightness. G tags each element's box.
// IDs: 0 empty, 1 greeting, 2 clock, 3 session, 4 user, 5 password,
//      7 notice, 8 preview, 9 help, 10 startup time.
uniform highp sampler2D ui_texture;
uniform vec2 resolution;
// Animated x, y, width, height in pixels, with the origin at the bottom left.
uniform vec4 focus_rect;
out vec4 color;

float focus_shape(vec2 pixel) {
    vec2 half_size = focus_rect.zw * 0.5;
    float radius = min(6.0, min(half_size.x, half_size.y));
    if (radius <= 0.0) return 0.0;
    vec2 offset = abs(pixel - (focus_rect.xy + half_size)) - (half_size - radius);
    float distance = length(max(offset, 0.0)) + min(max(offset.x, offset.y), 0.0) - radius;
    return 1.0 - smoothstep(-0.5, 0.5, distance);
}

void main() {
    vec2 ui = texelFetch(ui_texture, ivec2(gl_FragCoord.xy), 0).rg;
    // Moving glyphs can extend beyond their field, where its G tag is absent.
    float ink = ui.g > 0.0 ? ui.r : 0.0;
    vec3 focus = vec3(0.14, 0.18, 0.24) * focus_shape(gl_FragCoord.xy);
    color = vec4(mix(focus, vec3(1.0), ink), 1.0);
}
