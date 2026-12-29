#version 300 es
precision highp float;

// Dimensions of the current output, in pixels.
uniform vec2 resolution;
out vec4 color;

void main() {
    color = vec4(0.0, 0.0, 0.0, 1.0);
}
