#version 300 es
precision highp float;

// RG8 UI mask. R is glyph coverage multiplied by brightness.
// G bits 7–4: panel ID (0 outside; 1–15 configured in order).
// G bits 3–0: entry ID (0 panel background; 1–15 entries in panel order).
uniform highp sampler2D ui_texture;
uniform vec2 resolution;

uniform highp sampler2D image;
uniform vec2 image_resolution;
uniform float image_fade;

// Animated focus rectangle in pixels from the bottom left.
uniform vec4 focus_rect;
uniform float focus_radius;

// Monotonic seconds since process startup.
uniform float time;

struct Battery {
    float percentage;
    int status;
};
uniform Battery battery;

out vec4 color;

float rounded_rect(vec2 pixel, vec4 rect, float radius) {
    vec2 half_size = rect.zw * .5;
    if (min(half_size.x, half_size.y) <= 0.) return 0.;
    radius = min(radius, min(half_size.x, half_size.y));
    vec2 offset = abs(pixel - (rect.xy + half_size)) - (half_size - radius);
    float distance = length(max(offset, 0.)) + min(max(offset.x, offset.y), 0.) - radius;
    return 1. - smoothstep(-.5, .5, distance);
}

vec4 cover(vec2 pixel) {
    if (image_resolution.x <= 0.) return vec4(0);
    vec2 scale = resolution / image_resolution;
    vec2 extent = image_resolution * max(scale.x, scale.y);
    return texture(image, (pixel - resolution * .5) / extent + .5);
}

vec2 hash22(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * vec3(.1031, .1030, .0973));
    p3 += dot(p3, p3.yzx+33.33);
    return fract((p3.xx+p3.yz)*p3.zy);

}

void main() {
    vec2 pixel = gl_FragCoord.xy;
    vec2 ui = texelFetch(ui_texture, ivec2(pixel), 0).rg;
    int tag = int(round(ui.g*255.));


    vec3 diffuse = vec3(0);

    // background
    // diffuse = vec3(pixel/resolution, sin(time)*.5+.5);
    vec4 img = cover(pixel + (tag!=0 ? (hash22(pixel)-.5)*16. : vec2(0)));
    diffuse = mix(diffuse, img.rgb, img.a * pow(image_fade,.2));

    // panel
    diffuse = mix(diffuse, vec3(.1), (tag >> 4)!=0?.8:0.);

    // focus
    diffuse = mix(diffuse, vec3(1), rounded_rect(pixel, focus_rect, focus_radius)*.1);

    // text
    diffuse = mix(diffuse, vec3(1), (tag & 15)!=0?ui.r:0.);

    color = vec4(diffuse, 1);
}
