#version 300 es
precision highp float;

// RG8 UI mask. R is glyph coverage. G tags the entire bounding box of each element.
// IDs: 0 empty, 1 greeting, 2 clock, 3 session, 4 user, 5 password,
//      6 focus marker, 7 notice, 8 preview, 9 help, 10 startup time.
// Bit 7 of the tag (128) marks a dimmed placeholder.
uniform highp sampler2D ui_texture;
uniform vec2 resolution;
out vec4 color;

void main() {
    vec2 ui = texelFetch(ui_texture, ivec2(gl_FragCoord.xy), 0).rg;
    int tag = int(round(ui.g * 255.0));
    float brightness = (tag & 128) != 0 ? 128.0 / 255.0 : 1.0;
    color = vec4(vec3(ui.r * brightness), 1.0);
}
