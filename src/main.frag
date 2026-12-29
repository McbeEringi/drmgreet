#version 300 es
precision highp float;

// RG8 UI mask. R is glyph coverage multiplied by brightness. G stores the element ID throughout its box.
// IDs: 0 empty, 1 greeting, 2 clock, 3 session, 4 user, 5 password,
//      6 focus marker, 7 notice, 8 preview, 9 help, 10 startup time.
uniform highp sampler2D ui_texture;
uniform vec2 resolution;
out vec4 color;

void main() {
    float ink = texelFetch(ui_texture, ivec2(gl_FragCoord.xy), 0).r;
    color = vec4(vec3(ink), 1.0);
}
