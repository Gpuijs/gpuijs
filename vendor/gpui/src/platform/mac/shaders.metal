#include <metal_stdlib>
#include <simd/simd.h>

using namespace metal;

float4 hsla_to_rgba(Hsla hsla);
float3 srgb_to_linear(float3 color);
float3 linear_to_srgb(float3 color);
float4 srgb_to_oklab(float4 color);
float4 oklab_to_srgb(float4 color);
// Converts a gamma sRGB color to Oklch (L, C, h in turns).
float4 srgb_to_oklch(float4 color) {
  float4 lab = srgb_to_oklab(color);
  float chroma = max(sqrt(lab.g * lab.g + lab.b * lab.b), 0.0f);
  float hue = 0.0;
  if (chroma > 1e-6) {
    hue = atan2(lab.b, lab.g) / (2.0 * M_PI_F);
    if (hue < 0.0) hue += 1.0;
  }
  return float4(lab.r, chroma, hue, color.a);
}

// Converts an Oklch color (L, C, h in turns) to gamma sRGB.
float4 oklch_to_srgb(float4 color) {
  float theta = color.b * 2.0 * M_PI_F;
  float4 lab = float4(color.r, cos(theta) * color.g, sin(theta) * color.g, color.a);
  return oklab_to_srgb(lab);
}

// CSS Oklch interpolation: shorter-path hue, with powerless hues carried from the other end.
float4 mix_oklch(float4 color_a, float4 color_b, float s) {
  float ah = color_a.b;
  float bh = color_b.b;
  if (color_a.g <= 1e-6) ah = bh;
  if (color_b.g <= 1e-6) bh = ah;
  float dh = bh - ah;
  dh -= floor(dh + 0.5);
  float hue = fract(ah + dh * s + 1.0);
  return float4(
    mix(color_a.r, color_b.r, s),
    mix(color_a.g, color_b.g, s),
    hue,
    mix(color_a.a, color_b.a, s)
  );
}

float4 to_device_position(float2 unit_vertex, Bounds_ScaledPixels bounds,
                          constant Size_DevicePixels *viewport_size);
float4 to_device_position_transformed(float2 unit_vertex, Bounds_ScaledPixels bounds,
                          TransformationMatrix transformation,
                          constant Size_DevicePixels *input_viewport_size);

float2 to_tile_position(float2 unit_vertex, AtlasTile tile,
                        constant Size_DevicePixels *atlas_size);
float4 distance_from_clip_rect(float2 unit_vertex, Bounds_ScaledPixels bounds,
                               Bounds_ScaledPixels clip_bounds);
float4 distance_from_clip_rect_transformed(float2 unit_vertex, Bounds_ScaledPixels bounds,
                               Bounds_ScaledPixels clip_bounds, TransformationMatrix transformation);
float corner_dash_velocity(float dv1, float dv2);
float dash_alpha(float t, float period, float length, float dash_velocity,
                 float antialias_threshold);
float quarter_ellipse_sdf(float2 point, float2 radii);
float pick_corner_radius(float2 center_to_point, Corners_ScaledPixels corner_radii);
float quad_sdf(float2 point, Bounds_ScaledPixels bounds,
               Corners_ScaledPixels corner_radii);
float quad_sdf_impl(float2 center_to_point, float corner_radius);
float mask_alpha(float2 position, ContentMask_ScaledPixels mask);
float gaussian(float x, float sigma);
float2 erf(float2 x);
float blur_along_x(float x, float y, float sigma, float corner,
                   float2 half_size);
float4 over(float4 below, float4 above);
float radians(float degrees);
float4 fill_color(Background background, float2 position, Bounds_ScaledPixels bounds,
  float4 solid_color, float4 color0, float4 color1);

struct GradientColor {
  float4 solid;
  float4 color0;
  float4 color1;
};
GradientColor prepare_fill_color(uint tag, uint color_space, Hsla solid, Hsla color0, Hsla color1);

struct QuadVertexOutput {
  uint quad_id [[flat]];
  float4 position [[position]];
  float4 border_color [[flat]];
  float4 background_solid [[flat]];
  float4 background_color0 [[flat]];
  float4 background_color1 [[flat]];
  float clip_distance [[clip_distance]][4];
};

struct QuadFragmentInput {
  uint quad_id [[flat]];
  float4 position [[position]];
  float4 border_color [[flat]];
  float4 background_solid [[flat]];
  float4 background_color0 [[flat]];
  float4 background_color1 [[flat]];
};

vertex QuadVertexOutput quad_vertex(uint unit_vertex_id [[vertex_id]],
                                    uint quad_id [[instance_id]],
                                    constant float2 *unit_vertices
                                    [[buffer(QuadInputIndex_Vertices)]],
                                    constant Quad *quads
                                    [[buffer(QuadInputIndex_Quads)]],
                                    constant Size_DevicePixels *viewport_size
                                    [[buffer(QuadInputIndex_ViewportSize)]]) {
  float2 unit_vertex = unit_vertices[unit_vertex_id];
  Quad quad = quads[quad_id];
  float4 device_position =
      to_device_position(unit_vertex, quad.bounds, viewport_size);
  float4 clip_distance = distance_from_clip_rect(unit_vertex, quad.bounds,
                                                 quad.content_mask.bounds);
  float4 border_color = hsla_to_rgba(quad.border_color);

  GradientColor gradient = prepare_fill_color(
    quad.background.tag,
    quad.background.color_space,
    quad.background.solid,
    quad.background.colors[0].color,
    quad.background.colors[1].color
  );

  return QuadVertexOutput{
      quad_id,
      device_position,
      border_color,
      gradient.solid,
      gradient.color0,
      gradient.color1,
      {clip_distance.x, clip_distance.y, clip_distance.z, clip_distance.w}};
}

float4 quad_color(QuadFragmentInput input, Quad quad);

// gpuijs patch: a rounded content mask clips by coverage (the vertex clip is its bounding box).
fragment float4 quad_fragment(QuadFragmentInput input [[stage_in]],
                              constant Quad *quads
                              [[buffer(QuadInputIndex_Quads)]]) {
  Quad quad = quads[input.quad_id];
  float4 color = quad_color(input, quad);
  return color * float4(1., 1., 1., mask_alpha(input.position.xy, quad.content_mask));
}

float mask_alpha(float2 position, ContentMask_ScaledPixels mask) {
  if (mask.corner_radii.top_left == 0. && mask.corner_radii.top_right == 0. &&
      mask.corner_radii.bottom_right == 0. && mask.corner_radii.bottom_left == 0.) {
    return 1.;
  }
  return saturate(0.5 - quad_sdf(position, mask.bounds, mask.corner_radii));
}

float4 quad_color(QuadFragmentInput input, Quad quad) {
  float4 background_color = fill_color(quad.background, input.position.xy, quad.bounds,
    input.background_solid, input.background_color0, input.background_color1);

  bool unrounded = quad.corner_radii.top_left == 0.0 &&
    quad.corner_radii.bottom_left == 0.0 &&
    quad.corner_radii.top_right == 0.0 &&
    quad.corner_radii.bottom_right == 0.0;

  // Fast path when the quad is not rounded and doesn't have any border
  if (quad.border_widths.top == 0.0 &&
      quad.border_widths.left == 0.0 &&
      quad.border_widths.right == 0.0 &&
      quad.border_widths.bottom == 0.0 &&
      unrounded) {
    return background_color;
  }

  float2 size = float2(quad.bounds.size.width, quad.bounds.size.height);
  float2 half_size = size / 2.0;
  float2 point = input.position.xy - float2(quad.bounds.origin.x, quad.bounds.origin.y);
  float2 center_to_point = point - half_size;

  // Signed distance field threshold for inclusion of pixels. 0.5 is the
  // minimum distance between the center of the pixel and the edge.
  const float antialias_threshold = 0.5;

  // Radius of the nearest corner
  float corner_radius = pick_corner_radius(center_to_point, quad.corner_radii);

  // Width of the nearest borders
  float2 border = float2(
    center_to_point.x < 0.0 ? quad.border_widths.left : quad.border_widths.right,
    center_to_point.y < 0.0 ? quad.border_widths.top : quad.border_widths.bottom
  );

  // 0-width borders are reduced so that `inner_sdf >= antialias_threshold`.
  // The purpose of this is to not draw antialiasing pixels in this case.
  float2 reduced_border = float2(
    border.x == 0.0 ? -antialias_threshold : border.x,
    border.y == 0.0 ? -antialias_threshold : border.y);

  // Vector from the corner of the quad bounds to the point, after mirroring
  // the point into the bottom right quadrant. Both components are <= 0.
  float2 corner_to_point = fabs(center_to_point) - half_size;

  // Vector from the point to the center of the rounded corner's circle, also
  // mirrored into bottom right quadrant.
  float2 corner_center_to_point = corner_to_point + corner_radius;

  // Whether the nearest point on the border is rounded
  bool is_near_rounded_corner =
    corner_center_to_point.x >= 0.0 &&
    corner_center_to_point.y >= 0.0;

  // Vector from straight border inner corner to point.
  //
  // 0-width borders are turned into width -1 so that inner_sdf is > 1.0 near
  // the border. Without this, antialiasing pixels would be drawn.
  float2 straight_border_inner_corner_to_point = corner_to_point + reduced_border;

  // Whether the point is beyond the inner edge of the straight border
  bool is_beyond_inner_straight_border =
    straight_border_inner_corner_to_point.x > 0.0 ||
    straight_border_inner_corner_to_point.y > 0.0;


  // Whether the point is far enough inside the quad, such that the pixels are
  // not affected by the straight border.
  bool is_within_inner_straight_border =
    straight_border_inner_corner_to_point.x < -antialias_threshold &&
    straight_border_inner_corner_to_point.y < -antialias_threshold;

  // Fast path for points that must be part of the background
  if (is_within_inner_straight_border && !is_near_rounded_corner) {
    return background_color;
  }

  // Signed distance of the point to the outside edge of the quad's border
  float outer_sdf = quad_sdf_impl(corner_center_to_point, corner_radius);

  // Approximate signed distance of the point to the inside edge of the quad's
  // border. It is negative outside this edge (within the border), and
  // positive inside.
  //
  // This is not always an accurate signed distance:
  // * The rounded portions with varying border width use an approximation of
  //   nearest-point-on-ellipse.
  // * When it is quickly known to be outside the edge, -1.0 is used.
  float inner_sdf = 0.0;
  if (corner_center_to_point.x <= 0.0 || corner_center_to_point.y <= 0.0) {
    // Fast paths for straight borders
    inner_sdf = -max(straight_border_inner_corner_to_point.x,
                     straight_border_inner_corner_to_point.y);
  } else if (is_beyond_inner_straight_border) {
    // Fast path for points that must be outside the inner edge
    inner_sdf = -1.0;
  } else if (reduced_border.x == reduced_border.y) {
    // Fast path for circular inner edge.
    inner_sdf = -(outer_sdf + reduced_border.x);
  } else {
    float2 ellipse_radii = max(float2(0.0), float2(corner_radius) - reduced_border);
    inner_sdf = quarter_ellipse_sdf(corner_center_to_point, ellipse_radii);
  }

  // Negative when inside the border
  float border_sdf = max(inner_sdf, outer_sdf);

  float4 color = background_color;
  if (border_sdf < antialias_threshold) {
    float4 border_color = input.border_color;

    // gpuijs patch: a double border keeps the outer and inner thirds of its width.
    if (quad.border_style == 3) {
      float d_out = -outer_sdf;
      float band = d_out - inner_sdf;
      float gap = max(band / 3.0 - d_out, d_out - 2.0 * band / 3.0);
      border_color.a *= saturate(0.5 + gap);
    }

    // Dashed border logic when border_style == 1 (gpuijs patch: and dotted, 2)
    if (quad.border_style == 1 || quad.border_style == 2) {
      // Position along the perimeter in "dash space", where each dash
      // period has length 1
      float t = 0.0;

      // Total number of dash periods, so that the dash spacing can be
      // adjusted to evenly divide it
      float max_t = 0.0;

      // Border width is proportional to dash size. This is the behavior
      // used by browsers, but also avoids dashes from different segments
      // overlapping when dash size is smaller than the border width.
      //
      // Dash pattern: (2 * border width) dash, (1 * border width) gap
      float dash_length_per_width = quad.border_style == 2 ? 1.0 : 2.0;
      float dash_gap_per_width = 1.0;
      float dash_period_per_width = dash_length_per_width + dash_gap_per_width;

      // Since the dash size is determined by border width, the density of
      // dashes varies. Multiplying a pixel distance by this returns a
      // position in dash space - it has units (dash period / pixels). So
      // a dash velocity of (1 / 10) is 1 dash every 10 pixels.
      float dash_velocity = 0.0;

      // Dividing this by the border width gives the dash velocity
      float dv_numerator = 1.0 / dash_period_per_width;

      if (unrounded) {
        // When corners aren't rounded, the dashes are separately laid
        // out on each straight line, rather than around the whole
        // perimeter. This way each line starts and ends with a dash.
        bool is_horizontal = corner_center_to_point.x < corner_center_to_point.y;

        // Choosing the right border width for dashed borders.
        // TODO: A better solution exists taking a look at the whole file.
        // this does not fix single dashed borders at the corners
        float2 dashed_border = float2(
        fmax(quad.border_widths.bottom, quad.border_widths.top),
        fmax(quad.border_widths.right, quad.border_widths.left));

        float border_width = is_horizontal ? dashed_border.x : dashed_border.y;
        dash_velocity = dv_numerator / border_width;
        t = is_horizontal ? point.x : point.y;
        t *= dash_velocity;
        max_t = is_horizontal ? size.x : size.y;
        max_t *= dash_velocity;
      } else {
        // When corners are rounded, the dashes are laid out clockwise
        // around the whole perimeter.

        float r_tr = quad.corner_radii.top_right;
        float r_br = quad.corner_radii.bottom_right;
        float r_bl = quad.corner_radii.bottom_left;
        float r_tl = quad.corner_radii.top_left;

        float w_t = quad.border_widths.top;
        float w_r = quad.border_widths.right;
        float w_b = quad.border_widths.bottom;
        float w_l = quad.border_widths.left;

        // Straight side dash velocities
        float dv_t = w_t <= 0.0 ? 0.0 : dv_numerator / w_t;
        float dv_r = w_r <= 0.0 ? 0.0 : dv_numerator / w_r;
        float dv_b = w_b <= 0.0 ? 0.0 : dv_numerator / w_b;
        float dv_l = w_l <= 0.0 ? 0.0 : dv_numerator / w_l;

        // Straight side lengths in dash space
        float s_t = (size.x - r_tl - r_tr) * dv_t;
        float s_r = (size.y - r_tr - r_br) * dv_r;
        float s_b = (size.x - r_br - r_bl) * dv_b;
        float s_l = (size.y - r_bl - r_tl) * dv_l;

        float corner_dash_velocity_tr = corner_dash_velocity(dv_t, dv_r);
        float corner_dash_velocity_br = corner_dash_velocity(dv_b, dv_r);
        float corner_dash_velocity_bl = corner_dash_velocity(dv_b, dv_l);
        float corner_dash_velocity_tl = corner_dash_velocity(dv_t, dv_l);

        // Corner lengths in dash space
        float c_tr = r_tr * (M_PI_F / 2.0) * corner_dash_velocity_tr;
        float c_br = r_br * (M_PI_F / 2.0) * corner_dash_velocity_br;
        float c_bl = r_bl * (M_PI_F / 2.0) * corner_dash_velocity_bl;
        float c_tl = r_tl * (M_PI_F / 2.0) * corner_dash_velocity_tl;

        // Cumulative dash space upto each segment
        float upto_tr = s_t;
        float upto_r = upto_tr + c_tr;
        float upto_br = upto_r + s_r;
        float upto_b = upto_br + c_br;
        float upto_bl = upto_b + s_b;
        float upto_l = upto_bl + c_bl;
        float upto_tl = upto_l + s_l;
        max_t = upto_tl + c_tl;

        if (is_near_rounded_corner) {
          float radians = atan2(corner_center_to_point.y, corner_center_to_point.x);
          float corner_t = radians * corner_radius;

          if (center_to_point.x >= 0.0) {
            if (center_to_point.y < 0.0) {
              dash_velocity = corner_dash_velocity_tr;
              // Subtracted because radians is pi/2 to 0 when
              // going clockwise around the top right corner,
              // since the y axis has been flipped
              t = upto_r - corner_t * dash_velocity;
            } else {
              dash_velocity = corner_dash_velocity_br;
              // Added because radians is 0 to pi/2 when going
              // clockwise around the bottom-right corner
              t = upto_br + corner_t * dash_velocity;
            }
          } else {
            if (center_to_point.y >= 0.0) {
              dash_velocity = corner_dash_velocity_bl;
              // Subtracted because radians is pi/1 to 0 when
              // going clockwise around the bottom-left corner,
              // since the x axis has been flipped
              t = upto_l - corner_t * dash_velocity;
            } else {
              dash_velocity = corner_dash_velocity_tl;
              // Added because radians is 0 to pi/2 when going
              // clockwise around the top-left corner, since both
              // axis were flipped
              t = upto_tl + corner_t * dash_velocity;
            }
          }
        } else {
          // Straight borders
          bool is_horizontal = corner_center_to_point.x < corner_center_to_point.y;
          if (is_horizontal) {
            if (center_to_point.y < 0.0) {
              dash_velocity = dv_t;
              t = (point.x - r_tl) * dash_velocity;
            } else {
              dash_velocity = dv_b;
              t = upto_bl - (point.x - r_bl) * dash_velocity;
            }
          } else {
            if (center_to_point.x < 0.0) {
              dash_velocity = dv_l;
              t = upto_tl - (point.y - r_tl) * dash_velocity;
            } else {
              dash_velocity = dv_r;
              t = upto_r + (point.y - r_tr) * dash_velocity;
            }
          }
        }
      }

      float dash_length = dash_length_per_width / dash_period_per_width;
      float desired_dash_gap = dash_gap_per_width / dash_period_per_width;

      // Straight borders should start and end with a dash, so max_t is
      // reduced to cause this.
      max_t -= unrounded ? dash_length : 0.0;
      if (max_t >= 1.0) {
        // Adjust dash gap to evenly divide max_t
        float dash_count = floor(max_t);
        float dash_period = max_t / dash_count;
        border_color.a *= dash_alpha(t, dash_period, dash_length, dash_velocity,
                                     antialias_threshold);
      } else if (unrounded) {
        // When there isn't enough space for the full gap between the
        // two start / end dashes of a straight border, reduce gap to
        // make them fit.
        float dash_gap = max_t - dash_length;
        if (dash_gap > 0.0) {
          float dash_period = dash_length + dash_gap;
          border_color.a *= dash_alpha(t, dash_period, dash_length, dash_velocity,
                                       antialias_threshold);
        }
      }
    }

    // Blend the border on top of the background and then linearly interpolate
    // between the two as we slide inside the background.
    float4 blended_border = over(background_color, border_color);
    color = mix(background_color, blended_border,
                saturate(antialias_threshold - inner_sdf));
  }

  return color * float4(1.0, 1.0, 1.0, saturate(antialias_threshold - outer_sdf));
}

// Returns the dash velocity of a corner given the dash velocity of the two
// sides, by returning the slower velocity (larger dashes).
//
// Since 0 is used for dash velocity when the border width is 0 (instead of
// +inf), this returns the other dash velocity in that case.
//
// An alternative to this might be to appropriately interpolate the dash
// velocity around the corner, but that seems overcomplicated.
float corner_dash_velocity(float dv1, float dv2) {
  if (dv1 == 0.0) {
    return dv2;
  } else if (dv2 == 0.0) {
    return dv1;
  } else {
    return min(dv1, dv2);
  }
}

// Returns alpha used to render antialiased dashes.
// `t` is within the dash when `fmod(t, period) < length`.
float dash_alpha(
    float t, float period, float length, float dash_velocity,
    float antialias_threshold) {
  float half_period = period / 2.0;
  float half_length = length / 2.0;
  // Value in [-half_period, half_period]
  // The dash is in [-half_length, half_length]
  float centered = fmod(t + half_period - half_length, period) - half_period;
  // Signed distance for the dash, negative values are inside the dash
  float signed_distance = abs(centered) - half_length;
  // Antialiased alpha based on the signed distance
  return saturate(antialias_threshold - signed_distance / dash_velocity);
}

// This approximates distance to the nearest point to a quarter ellipse in a way
// that is sufficient for anti-aliasing when the ellipse is not very eccentric.
// The components of `point` are expected to be positive.
//
// Negative on the outside and positive on the inside.
float quarter_ellipse_sdf(float2 point, float2 radii) {
  // Scale the space to treat the ellipse like a unit circle
  float2 circle_vec = point / radii;
  float unit_circle_sdf = length(circle_vec) - 1.0;
  // Approximate up-scaling of the length by using the average of the radii.
  //
  // TODO: A better solution would be to use the gradient of the implicit
  // function for an ellipse to approximate a scaling factor.
  return unit_circle_sdf * (radii.x + radii.y) * -0.5;
}

struct ShadowVertexOutput {
  float4 position [[position]];
  float4 color [[flat]];
  uint shadow_id [[flat]];
  float clip_distance [[clip_distance]][4];
};

struct ShadowFragmentInput {
  float4 position [[position]];
  float4 color [[flat]];
  uint shadow_id [[flat]];
};

vertex ShadowVertexOutput shadow_vertex(
    uint unit_vertex_id [[vertex_id]], uint shadow_id [[instance_id]],
    constant float2 *unit_vertices [[buffer(ShadowInputIndex_Vertices)]],
    constant Shadow *shadows [[buffer(ShadowInputIndex_Shadows)]],
    constant Size_DevicePixels *viewport_size
    [[buffer(ShadowInputIndex_ViewportSize)]]) {
  float2 unit_vertex = unit_vertices[unit_vertex_id];
  Shadow shadow = shadows[shadow_id];

  float margin = 3. * shadow.blur_radius;
  // Set the bounds of the shadow and adjust its size based on the shadow's
  // spread radius to achieve the spreading effect
  Bounds_ScaledPixels bounds = shadow.bounds;
  bounds.origin.x -= margin;
  bounds.origin.y -= margin;
  bounds.size.width += 2. * margin;
  bounds.size.height += 2. * margin;
  // gpuijs patch: an inset shadow covers the padding box it is drawn inside.
  if (shadow.inset != 0) {
    bounds = shadow.clip_bounds;
  }

  float4 device_position =
      to_device_position(unit_vertex, bounds, viewport_size);
  float4 clip_distance =
      distance_from_clip_rect(unit_vertex, bounds, shadow.content_mask.bounds);
  float4 color = hsla_to_rgba(shadow.color);

  return ShadowVertexOutput{
      device_position,
      color,
      shadow_id,
      {clip_distance.x, clip_distance.y, clip_distance.z, clip_distance.w}};
}

fragment float4 shadow_fragment(ShadowFragmentInput input [[stage_in]],
                                constant Shadow *shadows
                                [[buffer(ShadowInputIndex_Shadows)]]) {
  Shadow shadow = shadows[input.shadow_id];

  float2 origin = float2(shadow.bounds.origin.x, shadow.bounds.origin.y);
  float2 size = float2(shadow.bounds.size.width, shadow.bounds.size.height);
  float2 half_size = size / 2.;
  float2 center = origin + half_size;
  float2 point = input.position.xy - center;
  float corner_radius;
  if (point.x < 0.) {
    if (point.y < 0.) {
      corner_radius = shadow.corner_radii.top_left;
    } else {
      corner_radius = shadow.corner_radii.bottom_left;
    }
  } else {
    if (point.y < 0.) {
      corner_radius = shadow.corner_radii.top_right;
    } else {
      corner_radius = shadow.corner_radii.bottom_right;
    }
  }

  float alpha;
  if (shadow.blur_radius == 0.) {
    float distance = quad_sdf(input.position.xy, shadow.bounds, shadow.corner_radii);
    alpha = saturate(0.5 - distance);
  } else {
    // The signal is only non-zero in a limited range, so don't waste samples
    float low = point.y - half_size.y;
    float high = point.y + half_size.y;
    float start = clamp(-3. * shadow.blur_radius, low, high);
    float end = clamp(3. * shadow.blur_radius, low, high);

    // Accumulate samples (we can get away with surprisingly few samples)
    float step = (end - start) / 4.;
    float y = start + step * 0.5;
    alpha = 0.;
    for (int i = 0; i < 4; i++) {
      alpha += blur_along_x(point.x, point.y - y, shadow.blur_radius,
                            corner_radius, half_size) *
               gaussian(y, shadow.blur_radius) * step;
      y += step;
    }
  }

  // gpuijs patch: inset, the padding box is shaded wherever the blurred hole doesn't cover.
  if (shadow.inset != 0) {
    float clip_distance =
        quad_sdf(input.position.xy, shadow.clip_bounds, shadow.clip_radii);
    alpha = saturate(0.5 - clip_distance) * (1. - alpha);
  }
  alpha *= mask_alpha(input.position.xy, shadow.content_mask);

  return input.color * float4(1., 1., 1., alpha);
}

struct UnderlineVertexOutput {
  float4 position [[position]];
  float4 color [[flat]];
  uint underline_id [[flat]];
  float clip_distance [[clip_distance]][4];
};

struct UnderlineFragmentInput {
  float4 position [[position]];
  float4 color [[flat]];
  uint underline_id [[flat]];
};

vertex UnderlineVertexOutput underline_vertex(
    uint unit_vertex_id [[vertex_id]], uint underline_id [[instance_id]],
    constant float2 *unit_vertices [[buffer(UnderlineInputIndex_Vertices)]],
    constant Underline *underlines [[buffer(UnderlineInputIndex_Underlines)]],
    constant Size_DevicePixels *viewport_size
    [[buffer(ShadowInputIndex_ViewportSize)]]) {
  float2 unit_vertex = unit_vertices[unit_vertex_id];
  Underline underline = underlines[underline_id];
  float4 device_position =
      to_device_position(unit_vertex, underline.bounds, viewport_size);
  float4 clip_distance = distance_from_clip_rect(unit_vertex, underline.bounds,
                                                 underline.content_mask.bounds);
  float4 color = hsla_to_rgba(underline.color);
  return UnderlineVertexOutput{
      device_position,
      color,
      underline_id,
      {clip_distance.x, clip_distance.y, clip_distance.z, clip_distance.w}};
}

fragment float4 underline_fragment(UnderlineFragmentInput input [[stage_in]],
                                   constant Underline *underlines
                                   [[buffer(UnderlineInputIndex_Underlines)]]) {
  const float WAVE_FREQUENCY = 2.0;
  const float WAVE_HEIGHT_RATIO = 0.8;

  Underline underline = underlines[input.underline_id];
  if (underline.wavy) {
    float half_thickness = underline.thickness * 0.5;
    float2 origin =
        float2(underline.bounds.origin.x, underline.bounds.origin.y);

    float2 st = ((input.position.xy - origin) / underline.bounds.size.height) -
                float2(0., 0.5);
    float frequency = (M_PI_F * WAVE_FREQUENCY * underline.thickness) / underline.bounds.size.height;
    float amplitude = (underline.thickness * WAVE_HEIGHT_RATIO) / underline.bounds.size.height;

    float sine = sin(st.x * frequency) * amplitude;
    float dSine = cos(st.x * frequency) * amplitude * frequency;
    float distance = (st.y - sine) / sqrt(1. + dSine * dSine);
    float distance_in_pixels = distance * underline.bounds.size.height;
    float distance_from_top_border = distance_in_pixels - half_thickness;
    float distance_from_bottom_border = distance_in_pixels + half_thickness;
    float alpha = saturate(
        0.5 - max(-distance_from_bottom_border, distance_from_top_border));
    return input.color * float4(1., 1., 1., alpha);
  } else {
    return input.color;
  }
}

struct MonochromeSpriteVertexOutput {
  float4 position [[position]];
  float2 tile_position;
  float4 color [[flat]];
  float4 clip_distance;
};

struct MonochromeSpriteFragmentInput {
  float4 position [[position]];
  float2 tile_position;
  float4 color [[flat]];
  float4 clip_distance;
};

vertex MonochromeSpriteVertexOutput monochrome_sprite_vertex(
    uint unit_vertex_id [[vertex_id]], uint sprite_id [[instance_id]],
    constant float2 *unit_vertices [[buffer(SpriteInputIndex_Vertices)]],
    constant MonochromeSprite *sprites [[buffer(SpriteInputIndex_Sprites)]],
    constant Size_DevicePixels *viewport_size
    [[buffer(SpriteInputIndex_ViewportSize)]],
    constant Size_DevicePixels *atlas_size
    [[buffer(SpriteInputIndex_AtlasTextureSize)]]) {
  float2 unit_vertex = unit_vertices[unit_vertex_id];
  MonochromeSprite sprite = sprites[sprite_id];
  float4 device_position =
      to_device_position_transformed(unit_vertex, sprite.bounds, sprite.transformation, viewport_size);
  float4 clip_distance = distance_from_clip_rect_transformed(unit_vertex, sprite.bounds,
                                                 sprite.content_mask.bounds, sprite.transformation);
  float2 tile_position = to_tile_position(unit_vertex, sprite.tile, atlas_size);
  float4 color = hsla_to_rgba(sprite.color);
  return MonochromeSpriteVertexOutput{
      device_position,
      tile_position,
      color,
      {clip_distance.x, clip_distance.y, clip_distance.z, clip_distance.w}};
}

fragment float4 monochrome_sprite_fragment(
    MonochromeSpriteFragmentInput input [[stage_in]],
    constant MonochromeSprite *sprites [[buffer(SpriteInputIndex_Sprites)]],
    texture2d<float> atlas_texture [[texture(SpriteInputIndex_AtlasTexture)]]) {
  if (any(input.clip_distance < float4(0.0))) {
    return float4(0.0);
  }

  constexpr sampler atlas_texture_sampler(mag_filter::linear,
                                          min_filter::linear);
  float4 sample =
      atlas_texture.sample(atlas_texture_sampler, input.tile_position);
  float4 color = input.color;
  color.a *= sample.a;
  return color;
}

struct PolychromeSpriteVertexOutput {
  float4 position [[position]];
  float2 tile_position;
  uint sprite_id [[flat]];
  float clip_distance [[clip_distance]][4];
};

struct PolychromeSpriteFragmentInput {
  float4 position [[position]];
  float2 tile_position;
  uint sprite_id [[flat]];
};

vertex PolychromeSpriteVertexOutput polychrome_sprite_vertex(
    uint unit_vertex_id [[vertex_id]], uint sprite_id [[instance_id]],
    constant float2 *unit_vertices [[buffer(SpriteInputIndex_Vertices)]],
    constant PolychromeSprite *sprites [[buffer(SpriteInputIndex_Sprites)]],
    constant Size_DevicePixels *viewport_size
    [[buffer(SpriteInputIndex_ViewportSize)]],
    constant Size_DevicePixels *atlas_size
    [[buffer(SpriteInputIndex_AtlasTextureSize)]]) {

  float2 unit_vertex = unit_vertices[unit_vertex_id];
  PolychromeSprite sprite = sprites[sprite_id];
  float4 device_position =
      to_device_position(unit_vertex, sprite.bounds, viewport_size);
  float4 clip_distance = distance_from_clip_rect(unit_vertex, sprite.bounds,
                                                 sprite.content_mask.bounds);
  float2 tile_position = to_tile_position(unit_vertex, sprite.tile, atlas_size);
  return PolychromeSpriteVertexOutput{
      device_position,
      tile_position,
      sprite_id,
      {clip_distance.x, clip_distance.y, clip_distance.z, clip_distance.w}};
}

fragment float4 polychrome_sprite_fragment(
    PolychromeSpriteFragmentInput input [[stage_in]],
    constant PolychromeSprite *sprites [[buffer(SpriteInputIndex_Sprites)]],
    texture2d<float> atlas_texture [[texture(SpriteInputIndex_AtlasTexture)]]) {
  PolychromeSprite sprite = sprites[input.sprite_id];
  constexpr sampler atlas_texture_sampler(mag_filter::linear,
                                          min_filter::linear);
  float4 sample =
      atlas_texture.sample(atlas_texture_sampler, input.tile_position);
  float distance =
      quad_sdf(input.position.xy, sprite.bounds, sprite.corner_radii);

  float4 color = sample;
  if (sprite.grayscale) {
    float grayscale = 0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b;
    color.r = grayscale;
    color.g = grayscale;
    color.b = grayscale;
  }
  color.a *= sprite.opacity * saturate(0.5 - distance) *
             mask_alpha(input.position.xy, sprite.content_mask);
  return color;
}

struct PathRasterizationVertexOutput {
  float4 position [[position]];
  float2 st_position;
  uint vertex_id [[flat]];
  float clip_rect_distance [[clip_distance]][4];
};

struct PathRasterizationFragmentInput {
  float4 position [[position]];
  float2 st_position;
  uint vertex_id [[flat]];
};

vertex PathRasterizationVertexOutput path_rasterization_vertex(
  uint vertex_id [[vertex_id]],
  constant PathRasterizationVertex *vertices [[buffer(PathRasterizationInputIndex_Vertices)]],
  constant Size_DevicePixels *atlas_size [[buffer(PathRasterizationInputIndex_ViewportSize)]]
) {
  PathRasterizationVertex v = vertices[vertex_id];
  float2 vertex_position = float2(v.xy_position.x, v.xy_position.y);
  float4 position = float4(
    vertex_position * float2(2. / atlas_size->width, -2. / atlas_size->height) + float2(-1., 1.),
    0.,
    1.
  );
  return PathRasterizationVertexOutput{
      position,
      float2(v.st_position.x, v.st_position.y),
      vertex_id,
      {
        v.xy_position.x - v.bounds.origin.x,
        v.bounds.origin.x + v.bounds.size.width - v.xy_position.x,
        v.xy_position.y - v.bounds.origin.y,
        v.bounds.origin.y + v.bounds.size.height - v.xy_position.y
      }
  };
}

fragment float4 path_rasterization_fragment(
  PathRasterizationFragmentInput input [[stage_in]],
  constant PathRasterizationVertex *vertices [[buffer(PathRasterizationInputIndex_Vertices)]]
) {
  float2 dx = dfdx(input.st_position);
  float2 dy = dfdy(input.st_position);

  PathRasterizationVertex v = vertices[input.vertex_id];
  Background background = v.color;
  Bounds_ScaledPixels path_bounds = v.bounds;
  float alpha;
  if (length(float2(dx.x, dy.x)) < 0.001) {
    alpha = 1.0;
  } else {
    float2 gradient = float2(
      (2. * input.st_position.x) * dx.x - dx.y,
      (2. * input.st_position.x) * dy.x - dy.y
    );
    float f = (input.st_position.x * input.st_position.x) - input.st_position.y;
    float distance = f / length(gradient);
    alpha = saturate(0.5 - distance);
  }

  GradientColor gradient_color = prepare_fill_color(
    background.tag,
    background.color_space,
    background.solid,
    background.colors[0].color,
    background.colors[1].color
  );

  float4 color = fill_color(
    background,
    input.position.xy,
    path_bounds,
    gradient_color.solid,
    gradient_color.color0,
    gradient_color.color1
  );
  return float4(color.rgb * color.a * alpha, alpha * color.a);
}

struct PathSpriteVertexOutput {
  float4 position [[position]];
  float2 texture_coords;
};

vertex PathSpriteVertexOutput path_sprite_vertex(
  uint unit_vertex_id [[vertex_id]],
  uint sprite_id [[instance_id]],
  constant float2 *unit_vertices [[buffer(SpriteInputIndex_Vertices)]],
  constant PathSprite *sprites [[buffer(SpriteInputIndex_Sprites)]],
  constant Size_DevicePixels *viewport_size [[buffer(SpriteInputIndex_ViewportSize)]]
) {
  float2 unit_vertex = unit_vertices[unit_vertex_id];
  PathSprite sprite = sprites[sprite_id];
  // Don't apply content mask because it was already accounted for when
  // rasterizing the path.
  float4 device_position =
      to_device_position(unit_vertex, sprite.bounds, viewport_size);

  float2 screen_position = float2(sprite.bounds.origin.x, sprite.bounds.origin.y) + unit_vertex * float2(sprite.bounds.size.width, sprite.bounds.size.height);
  float2 texture_coords = screen_position / float2(viewport_size->width, viewport_size->height);

  return PathSpriteVertexOutput{
    device_position,
    texture_coords
  };
}

fragment float4 path_sprite_fragment(
  PathSpriteVertexOutput input [[stage_in]],
  texture2d<float> intermediate_texture [[texture(SpriteInputIndex_AtlasTexture)]]
) {
  constexpr sampler intermediate_texture_sampler(mag_filter::linear, min_filter::linear);
  return intermediate_texture.sample(intermediate_texture_sampler, input.texture_coords);
}

// gpuijs patch: the group texture (the whole viewport) stretched over its transformed quad.
vertex PathSpriteVertexOutput group_sprite_vertex(
  uint unit_vertex_id [[vertex_id]],
  constant float2 *unit_vertices [[buffer(SpriteInputIndex_Vertices)]],
  constant TransformationMatrix *transformation [[buffer(SpriteInputIndex_Sprites)]],
  constant Size_DevicePixels *viewport_size [[buffer(SpriteInputIndex_ViewportSize)]]
) {
  float2 unit_vertex = unit_vertices[unit_vertex_id];
  Bounds_ScaledPixels viewport;
  viewport.origin.x = 0.;
  viewport.origin.y = 0.;
  viewport.size.width = (float)viewport_size->width;
  viewport.size.height = (float)viewport_size->height;
  return PathSpriteVertexOutput{
    to_device_position_transformed(unit_vertex, viewport, *transformation, viewport_size),
    unit_vertex
  };
}

// gpuijs patch: `GroupComposite` in metal_renderer.rs; float4s and floats, so both layouts agree.
struct GroupComposite {
  float4 rows[4];
  float4 offset;
  float opacity;
  float pad0;
  float pad1;
  float pad2;
  // gpuijs patch: CSS `clip-path` (kind 0 none, 1 ellipse, 2 polygon, 3 inset; count,
  // evenodd flag, blend id in BlendMode's order), `mask-image` stops and the viewport.
  float4 clip_kind;
  float4 clip_center;
  float4 clip_radii;
  float4 polygon[32];
  float4 mask_bounds;
  float4 mask_dir;
  float4 mask_stops[8];
  float4 mask_positions[8];
  float2 viewport_size;
  float pad3;
  float pad4;
};

float group_lum(float3 c) {
  return 0.3 * c.r + 0.59 * c.g + 0.11 * c.b;
}

float3 group_clip_color(float3 c_in) {
  float3 c = c_in;
  float l = group_lum(c);
  float n = min(c.r, min(c.g, c.b));
  float x = max(c.r, max(c.g, c.b));
  if (n < 0.) {
    c = l + (c - l) * (l / (l - n));
  }
  if (x > 1.) {
    c = l + (c - l) * ((1. - l) / (x - l));
  }
  return c;
}

float3 group_set_lum(float3 c_in, float l) {
  return group_clip_color(c_in + float3(l - group_lum(c_in)));
}

float3 group_set_sat(float3 c_in, float s) {
  float mx = max(c_in.r, max(c_in.g, c_in.b));
  float mn = min(c_in.r, min(c_in.g, c_in.b));
  if (mx <= mn) {
    return float3(0.);
  }
  float mid = ((c_in.r + c_in.g + c_in.b) - mx - mn) * s / (mx - mn);
  float3 c = float3(0.);
  c.r = c_in.r >= mx ? s : (c_in.r <= mn ? 0. : mid);
  c.g = c_in.g >= mx ? s : (c_in.g <= mn ? 0. : mid);
  c.b = c_in.b >= mx ? s : (c_in.b <= mn ? 0. : mid);
  return c;
}

float group_blend_channel(int mode, float cb, float cs) {
  switch (mode) {
    case 1: return cb * cs;
    case 2: return 1. - (1. - cb) * (1. - cs);
    case 3: return cb <= 0.5 ? 2. * cb * cs : 1. - 2. * (1. - cb) * (1. - cs);
    case 4: return min(cb, cs);
    case 5: return max(cb, cs);
    case 6: return cs >= 1. ? 1. : min(1., cb / max(1. - cs, 1e-6));
    case 7: return cb <= 0. ? 0. : 1. - min(1., (1. - cb) / max(cs, 1e-6));
    case 8: return cs <= 0.5 ? 2. * cs * cb : 1. - 2. * (1. - cs) * (1. - cb);
    case 9: {
      if (cs <= 0.5) {
        return cb - (1. - 2. * cs) * cb * (1. - cb);
      }
      float d = cb <= 0.25 ? ((16. * cb - 12.) * cb + 4.) * cb : sqrt(cb);
      return cb + (2. * cs - 1.) * (d - cb);
    }
    case 10: return fabs(cb - cs);
    default: return cb + cs - 2. * cb * cs;
  }
}

float3 group_blend_color(int mode, float3 cb, float3 cs) {
  switch (mode) {
    case 12:
      return group_set_lum(group_set_sat(cs, max(cb.r, max(cb.g, cb.b)) - min(cb.r, min(cb.g, cb.b))), group_lum(cb));
    case 13:
      return group_set_lum(group_set_sat(cb, max(cs.r, max(cs.g, cs.b)) - min(cs.r, min(cs.g, cs.b))), group_lum(cb));
    case 14:
      return group_set_lum(cs, group_lum(cb));
    case 15:
      return group_set_lum(cb, group_lum(cs));
    default:
      return float3(
        group_blend_channel(mode, cb.r, cs.r),
        group_blend_channel(mode, cb.g, cs.g),
        group_blend_channel(mode, cb.b, cs.b));
  }
}

// Coverage (0..1, antialiased) of the group's `clip-path` shape at `position`, in the
// group's own (pre-transform) pixels.
float group_clip_coverage(constant GroupComposite *composite, float2 position) {
  uint kind = uint(composite->clip_kind.x + 0.5);
  if (kind == 0) {
    return 1.;
  }
  if (kind == 1) {
    float2 radii = composite->clip_center.zw;
    if (radii.x <= 0. || radii.y <= 0.) {
      return 0.;
    }
    float2 q = (position - composite->clip_center.xy) / radii;
    float sdf = (length(q) - 1.) * (radii.x + radii.y) * 0.5;
    return saturate(0.5 - sdf);
  }
  if (kind == 3) {
    Bounds_ScaledPixels bounds;
    bounds.origin.x = composite->clip_center.x;
    bounds.origin.y = composite->clip_center.y;
    bounds.size.width = composite->clip_center.z;
    bounds.size.height = composite->clip_center.w;
    Corners_ScaledPixels radii;
    radii.top_left = composite->clip_radii.x;
    radii.top_right = composite->clip_radii.y;
    radii.bottom_right = composite->clip_radii.z;
    radii.bottom_left = composite->clip_radii.w;
    return saturate(0.5 - quad_sdf(position, bounds, radii));
  }
  uint n = uint(composite->clip_kind.y + 0.5);
  if (n < 3) {
    return 1.;
  }
  int winding = 0;
  int crossings = 0;
  float min_dist = 1e9;
  for (uint i = 0; i < 32; i++) {
    if (i >= n) {
      break;
    }
    float2 a = composite->polygon[i].xy;
    float2 b = composite->polygon[(i + 1) % n].xy;
    float2 ab = b - a;
    float t = clamp(dot(position - a, ab) / max(dot(ab, ab), 1e-9), 0., 1.);
    min_dist = min(min_dist, length(position - (a + ab * t)));
    float is_left = (b.x - a.x) * (position.y - a.y) - (position.x - a.x) * (b.y - a.y);
    if (a.y <= position.y) {
      if (b.y > position.y && is_left > 0.) {
        winding++;
      }
    } else {
      if (b.y <= position.y && is_left < 0.) {
        winding--;
      }
    }
    if ((a.y > position.y) != (b.y > position.y)) {
      float x_intersect = a.x + (position.y - a.y) * (b.x - a.x) / (b.y - a.y);
      if (position.x < x_intersect) {
        crossings++;
      }
    }
  }
  bool inside = composite->clip_kind.z > 0.5 ? (crossings % 2 == 1) : (winding != 0);
  float signed_dist = inside ? -min_dist : min_dist;
  return saturate(0.5 - signed_dist);
}

float group_mask_stop_value(constant GroupComposite *composite, uint i) {
  float4 c = composite->mask_stops[i];
  float luminance = 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
  return composite->mask_dir.w > 0.5 ? c.a * luminance : c.a;
}

// The `mask-image` gradient's alpha at `position`, in the group's own pixels.
float group_mask_alpha(constant GroupComposite *composite, float2 position) {
  float2 bounds_size = composite->mask_bounds.zw;
  if (bounds_size.x <= 0. || bounds_size.y <= 0.) {
    return 1.;
  }
  uint n = uint(composite->mask_dir.z + 0.5);
  if (n < 2) {
    return 1.;
  }
  float2 direction = composite->mask_dir.xy;
  float line = fabs(bounds_size.x * direction.x) + fabs(bounds_size.y * direction.y);
  float2 center = composite->mask_bounds.xy + bounds_size * 0.5;
  float t = clamp(dot(position - center, direction) / max(line, 1e-6) + 0.5,
                  composite->mask_positions[0].x, composite->mask_positions[n - 1].x);
  uint i = 0;
  while (i + 1 < n && t > composite->mask_positions[i + 1].x) {
    i++;
  }
  if (i + 1 >= n) {
    return group_mask_stop_value(composite, n - 1);
  }
  float a = composite->mask_positions[i].x;
  float b = composite->mask_positions[i + 1].x;
  float s = clamp((t - a) / max(b - a, 1e-6), 0., 1.);
  return mix(group_mask_stop_value(composite, i), group_mask_stop_value(composite, i + 1), s);
}

// gpuijs patch: a group's premultiplied pixels, recolored by CSS `filter`'s color matrix (which
// works on unpremultiplied color) and scaled by the group's opacity. Linear filtering keeps a
// scaled group smooth and is exact at scale 1, where texels and pixels line up. The second
// texture (slot 5) is what a blended group composites over, copied before compositing.
fragment float4 group_sprite_fragment(
  PathSpriteVertexOutput input [[stage_in]],
  texture2d<float> group_texture [[texture(SpriteInputIndex_AtlasTexture)]],
  texture2d<float> dst_texture [[texture(5)]],
  constant GroupComposite *composite [[buffer(SpriteInputIndex_AtlasTextureSize)]]
) {
  constexpr sampler group_texture_sampler(mag_filter::linear, min_filter::linear);
  float4 pixel = group_texture.sample(group_texture_sampler, input.texture_coords);
  float4 color = pixel.a > 0. ? float4(pixel.rgb / pixel.a, pixel.a) : float4(0.);
  float4 out = saturate(float4(
    dot(composite->rows[0], color),
    dot(composite->rows[1], color),
    dot(composite->rows[2], color),
    dot(composite->rows[3], color)
  ) + composite->offset);
  // `clip-path`/`mask-image` are evaluated in the group's own pixels, so a transform
  // moves the clipped result with the group.
  float2 local = input.texture_coords * composite->viewport_size;
  float coverage = group_clip_coverage(composite, local) * group_mask_alpha(composite, local);
  float scale = composite->opacity * coverage;
  float src_a = out.a * scale;
  int blend_id = int(composite->clip_kind.w + 0.5);
  if (blend_id == 0) {
    return float4(out.rgb * out.a * scale, src_a);
  }
  float4 dst = dst_texture.sample(group_texture_sampler, input.position.xy / composite->viewport_size);
  float3 cb = dst.a > 0. ? dst.rgb / dst.a : float3(0.);
  float3 blended = group_blend_color(blend_id, cb, out.rgb);
  float3 co = src_a * (1. - dst.a) * out.rgb + src_a * dst.a * blended
      + (1. - src_a) * dst.a * cb;
  float ao = src_a + dst.a * (1. - src_a);
  return float4(co, ao);
}

struct SurfaceVertexOutput {
  float4 position [[position]];
  float2 texture_position;
  float clip_distance [[clip_distance]][4];
};

struct SurfaceFragmentInput {
  float4 position [[position]];
  float2 texture_position;
};

vertex SurfaceVertexOutput surface_vertex(
    uint unit_vertex_id [[vertex_id]], uint surface_id [[instance_id]],
    constant float2 *unit_vertices [[buffer(SurfaceInputIndex_Vertices)]],
    constant SurfaceBounds *surfaces [[buffer(SurfaceInputIndex_Surfaces)]],
    constant Size_DevicePixels *viewport_size
    [[buffer(SurfaceInputIndex_ViewportSize)]],
    constant Size_DevicePixels *texture_size
    [[buffer(SurfaceInputIndex_TextureSize)]]) {
  float2 unit_vertex = unit_vertices[unit_vertex_id];
  SurfaceBounds surface = surfaces[surface_id];
  float4 device_position =
      to_device_position(unit_vertex, surface.bounds, viewport_size);
  float4 clip_distance = distance_from_clip_rect(unit_vertex, surface.bounds,
                                                 surface.content_mask.bounds);
  // We are going to copy the whole texture, so the texture position corresponds
  // to the current vertex of the unit triangle.
  float2 texture_position = unit_vertex;
  return SurfaceVertexOutput{
      device_position,
      texture_position,
      {clip_distance.x, clip_distance.y, clip_distance.z, clip_distance.w}};
}

fragment float4 surface_fragment(SurfaceFragmentInput input [[stage_in]],
                                 texture2d<float> y_texture
                                 [[texture(SurfaceInputIndex_YTexture)]],
                                 texture2d<float> cb_cr_texture
                                 [[texture(SurfaceInputIndex_CbCrTexture)]]) {
  constexpr sampler texture_sampler(mag_filter::linear, min_filter::linear);
  const float4x4 ycbcrToRGBTransform =
      float4x4(float4(+1.0000f, +1.0000f, +1.0000f, +0.0000f),
               float4(+0.0000f, -0.3441f, +1.7720f, +0.0000f),
               float4(+1.4020f, -0.7141f, +0.0000f, +0.0000f),
               float4(-0.7010f, +0.5291f, -0.8860f, +1.0000f));
  float4 ycbcr = float4(
      y_texture.sample(texture_sampler, input.texture_position).r,
      cb_cr_texture.sample(texture_sampler, input.texture_position).rg, 1.0);

  return ycbcrToRGBTransform * ycbcr;
}

float4 hsla_to_rgba(Hsla hsla) {
  float h = hsla.h * 6.0; // Now, it's an angle but scaled in [0, 6) range
  float s = hsla.s;
  float l = hsla.l;
  float a = hsla.a;

  float c = (1.0 - fabs(2.0 * l - 1.0)) * s;
  float x = c * (1.0 - fabs(fmod(h, 2.0) - 1.0));
  float m = l - c / 2.0;

  float r = 0.0;
  float g = 0.0;
  float b = 0.0;

  if (h >= 0.0 && h < 1.0) {
    r = c;
    g = x;
    b = 0.0;
  } else if (h >= 1.0 && h < 2.0) {
    r = x;
    g = c;
    b = 0.0;
  } else if (h >= 2.0 && h < 3.0) {
    r = 0.0;
    g = c;
    b = x;
  } else if (h >= 3.0 && h < 4.0) {
    r = 0.0;
    g = x;
    b = c;
  } else if (h >= 4.0 && h < 5.0) {
    r = x;
    g = 0.0;
    b = c;
  } else {
    r = c;
    g = 0.0;
    b = x;
  }

  float4 rgba;
  rgba.x = (r + m);
  rgba.y = (g + m);
  rgba.z = (b + m);
  rgba.w = a;
  return rgba;
}

float3 srgb_to_linear(float3 color) {
  return pow(color, float3(2.2));
}

float3 linear_to_srgb(float3 color) {
  return pow(color, float3(1.0 / 2.2));
}

// Converts a sRGB color to the Oklab color space.
// Reference: https://bottosson.github.io/posts/oklab/#converting-from-linear-srgb-to-oklab
float4 srgb_to_oklab(float4 color) {
  // Convert non-linear sRGB to linear sRGB
  color = float4(srgb_to_linear(color.rgb), color.a);

  float l = 0.4122214708 * color.r + 0.5363325363 * color.g + 0.0514459929 * color.b;
  float m = 0.2119034982 * color.r + 0.6806995451 * color.g + 0.1073969566 * color.b;
  float s = 0.0883024619 * color.r + 0.2817188376 * color.g + 0.6299787005 * color.b;

  float l_ = pow(l, 1.0/3.0);
  float m_ = pow(m, 1.0/3.0);
  float s_ = pow(s, 1.0/3.0);

  return float4(
   	0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
   	1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
   	0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
   	color.a
  );
}

// Converts an Oklab color to the sRGB color space.
float4 oklab_to_srgb(float4 color) {
  float l_ = color.r + 0.3963377774 * color.g + 0.2158037573 * color.b;
  float m_ = color.r - 0.1055613458 * color.g - 0.0638541728 * color.b;
  float s_ = color.r - 0.0894841775 * color.g - 1.2914855480 * color.b;

  float l = l_ * l_ * l_;
  float m = m_ * m_ * m_;
  float s = s_ * s_ * s_;

  float3 linear_rgb = float3(
   	4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
   	-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
   	-0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s
  );

  // Convert linear sRGB to non-linear sRGB
  return float4(linear_to_srgb(linear_rgb), color.a);
}

float4 to_device_position(float2 unit_vertex, Bounds_ScaledPixels bounds,
                          constant Size_DevicePixels *input_viewport_size) {
  float2 position =
      unit_vertex * float2(bounds.size.width, bounds.size.height) +
      float2(bounds.origin.x, bounds.origin.y);
  float2 viewport_size = float2((float)input_viewport_size->width,
                                (float)input_viewport_size->height);
  float2 device_position =
      position / viewport_size * float2(2., -2.) + float2(-1., 1.);
  return float4(device_position, 0., 1.);
}

float4 to_device_position_transformed(float2 unit_vertex, Bounds_ScaledPixels bounds,
                          TransformationMatrix transformation,
                          constant Size_DevicePixels *input_viewport_size) {
  float2 position =
      unit_vertex * float2(bounds.size.width, bounds.size.height) +
      float2(bounds.origin.x, bounds.origin.y);

  // Apply the transformation matrix to the position via matrix multiplication.
  float2 transformed_position = float2(0, 0);
  transformed_position[0] = position[0] * transformation.rotation_scale[0][0] + position[1] * transformation.rotation_scale[0][1];
  transformed_position[1] = position[0] * transformation.rotation_scale[1][0] + position[1] * transformation.rotation_scale[1][1];

  // Add in the translation component of the transformation matrix.
  transformed_position[0] += transformation.translation[0];
  transformed_position[1] += transformation.translation[1];

  float2 viewport_size = float2((float)input_viewport_size->width,
                                (float)input_viewport_size->height);
  float2 device_position =
      transformed_position / viewport_size * float2(2., -2.) + float2(-1., 1.);
  return float4(device_position, 0., 1.);
}


float2 to_tile_position(float2 unit_vertex, AtlasTile tile,
                        constant Size_DevicePixels *atlas_size) {
  float2 tile_origin = float2(tile.bounds.origin.x, tile.bounds.origin.y);
  float2 tile_size = float2(tile.bounds.size.width, tile.bounds.size.height);
  return (tile_origin + unit_vertex * tile_size) /
         float2((float)atlas_size->width, (float)atlas_size->height);
}

// Selects corner radius based on quadrant.
float pick_corner_radius(float2 center_to_point, Corners_ScaledPixels corner_radii) {
  if (center_to_point.x < 0.) {
    if (center_to_point.y < 0.) {
      return corner_radii.top_left;
    } else {
      return corner_radii.bottom_left;
    }
  } else {
    if (center_to_point.y < 0.) {
      return corner_radii.top_right;
    } else {
      return corner_radii.bottom_right;
    }
  }
}

// Signed distance of the point to the quad's border - positive outside the
// border, and negative inside.
float quad_sdf(float2 point, Bounds_ScaledPixels bounds,
               Corners_ScaledPixels corner_radii) {
    float2 half_size = float2(bounds.size.width, bounds.size.height) / 2.0;
    float2 center = float2(bounds.origin.x, bounds.origin.y) + half_size;
    float2 center_to_point = point - center;
    float corner_radius = pick_corner_radius(center_to_point, corner_radii);
    float2 corner_to_point = fabs(center_to_point) - half_size;
    float2 corner_center_to_point = corner_to_point + corner_radius;
    return quad_sdf_impl(corner_center_to_point, corner_radius);
}

// Implementation of quad signed distance field
float quad_sdf_impl(float2 corner_center_to_point, float corner_radius) {
    if (corner_radius == 0.0) {
        // Fast path for unrounded corners
        return max(corner_center_to_point.x, corner_center_to_point.y);
    } else {
        // Signed distance of the point from a quad that is inset by corner_radius
        // It is negative inside this quad, and positive outside
        float signed_distance_to_inset_quad =
            // 0 inside the inset quad, and positive outside
            length(max(float2(0.0), corner_center_to_point)) +
            // 0 outside the inset quad, and negative inside
            min(0.0, max(corner_center_to_point.x, corner_center_to_point.y));

        return signed_distance_to_inset_quad - corner_radius;
    }
}

// A standard gaussian function, used for weighting samples
float gaussian(float x, float sigma) {
  return exp(-(x * x) / (2. * sigma * sigma)) / (sqrt(2. * M_PI_F) * sigma);
}

// This approximates the error function, needed for the gaussian integral
float2 erf(float2 x) {
  float2 s = sign(x);
  float2 a = abs(x);
  float2 r1 = 1. + (0.278393 + (0.230389 + (0.000972 + 0.078108 * a) * a) * a) * a;
  float2 r2 = r1 * r1;
  return s - s / (r2 * r2);
}

float blur_along_x(float x, float y, float sigma, float corner,
                   float2 half_size) {
  float delta = min(half_size.y - corner - abs(y), 0.);
  float curved =
      half_size.x - corner + sqrt(max(0., corner * corner - delta * delta));
  float2 integral =
      0.5 + 0.5 * erf((x + float2(-curved, curved)) * (sqrt(0.5) / sigma));
  return integral.y - integral.x;
}

float4 distance_from_clip_rect(float2 unit_vertex, Bounds_ScaledPixels bounds,
                               Bounds_ScaledPixels clip_bounds) {
  float2 position =
      unit_vertex * float2(bounds.size.width, bounds.size.height) +
      float2(bounds.origin.x, bounds.origin.y);
  return float4(position.x - clip_bounds.origin.x,
                clip_bounds.origin.x + clip_bounds.size.width - position.x,
                position.y - clip_bounds.origin.y,
                clip_bounds.origin.y + clip_bounds.size.height - position.y);
}

float4 distance_from_clip_rect_transformed(float2 unit_vertex, Bounds_ScaledPixels bounds,
                               Bounds_ScaledPixels clip_bounds, TransformationMatrix transformation) {
  float2 position =
      unit_vertex * float2(bounds.size.width, bounds.size.height) +
      float2(bounds.origin.x, bounds.origin.y);
  float2 transformed_position = float2(0, 0);
  transformed_position[0] = position[0] * transformation.rotation_scale[0][0] + position[1] * transformation.rotation_scale[0][1];
  transformed_position[1] = position[0] * transformation.rotation_scale[1][0] + position[1] * transformation.rotation_scale[1][1];
  transformed_position[0] += transformation.translation[0];
  transformed_position[1] += transformation.translation[1];

  return float4(transformed_position.x - clip_bounds.origin.x,
                clip_bounds.origin.x + clip_bounds.size.width - transformed_position.x,
                transformed_position.y - clip_bounds.origin.y,
                clip_bounds.origin.y + clip_bounds.size.height - transformed_position.y);
}

float4 over(float4 below, float4 above) {
  float4 result;
  float alpha = above.a + below.a * (1.0 - above.a);
  result.rgb =
      (above.rgb * above.a + below.rgb * below.a * (1.0 - above.a)) / alpha;
  result.a = alpha;
  return result;
}

GradientColor prepare_fill_color(uint tag, uint color_space, Hsla solid,
                                     Hsla color0, Hsla color1) {
  GradientColor out;
  if (tag == 0 || tag == 2) {
    out.solid = hsla_to_rgba(solid);
  } else if (tag == 1) {
    out.color0 = hsla_to_rgba(color0);
    out.color1 = hsla_to_rgba(color1);

    // Prepare color space in vertex for avoid conversion
    // in fragment shader for performance reasons
    if (color_space == 1) {
      // Oklab
      out.color0 = srgb_to_oklab(out.color0);
      out.color1 = srgb_to_oklab(out.color1);
    }
  }

  return out;
}

float2x2 rotate2d(float angle) {
    float s = sin(angle);
    float c = cos(angle);
    return float2x2(c, -s, s, c);
}

// gpuijs patch: the color at `t` (0 at the start of the gradient line, 1 at its end) between the
// gradient's stops, interpolated in its color space.
float4 gradient_color_at(Background background, float t) {
  uint n = clamp(background.stop_count, 2u, 16u);
  if (background.repeat > 0.0) {
    t = fract(t / background.repeat);
  }
  uint i = 0;
  while (i + 2 < n && t > background.colors[i + 1].percentage) {
    i++;
  }
  LinearColorStop a = background.colors[i];
  LinearColorStop b = background.colors[i + 1];
  float s = clamp((t - a.percentage) / max(b.percentage - a.percentage, 1e-6), 0.0, 1.0);
  float4 from = hsla_to_rgba(a.color);
  float4 to = hsla_to_rgba(b.color);
  if (background.color_space == 1) {
    return oklab_to_srgb(mix(srgb_to_oklab(from), srgb_to_oklab(to), s));
  }
  if (background.color_space == 2) {
    return oklch_to_srgb(mix_oklch(srgb_to_oklch(from), srgb_to_oklch(to), s));
  }
  return mix(from, to, s);
}

float4 fill_color(Background background,
                      float2 position,
                      Bounds_ScaledPixels bounds,
                      float4 solid_color, float4 color0, float4 color1) {
  float4 color;

  switch (background.tag) {
    case 0:
      color = solid_color;
      break;
    case 1: {
      // gpuijs patch: the CSS gradient line, through the center at the angle (clockwise from the
      // top), as long as the box's projection onto it, so its ends touch the corners.
      float radians = background.gradient_angle_or_pattern_height * (M_PI_F / 180.0);
      float2 direction = float2(sin(radians), -cos(radians));
      float2 half_size = float2(bounds.size.width, bounds.size.height) / 2.;
      float2 center = float2(bounds.origin.x, bounds.origin.y) + half_size;
      float line = abs(bounds.size.width * direction.x) + abs(bounds.size.height * direction.y);
      float t = dot(position - center, direction) / max(line, 1e-6) + 0.5;

      // gpuijs patch: between any of the stops, not only two.
      color = gradient_color_at(background, t);
      break;
    }
    // gpuijs patch: a radial gradient about the center, reaching the farthest corner as a circle
    // or as an ellipse with the box's proportions.
    case 3: {
      float2 half_size = float2(bounds.size.width, bounds.size.height) / 2.;
      float2 center = float2(bounds.origin.x, bounds.origin.y) + half_size;
      float2 d = position - center;
      float t = background.gradient_angle_or_pattern_height > 0.5
        ? length(d) / length(half_size)
        : length(d / half_size) / 1.41421356;
      color = gradient_color_at(background, t);
      break;
    }
    // gpuijs patch: a conic gradient about the center.
    case 4: {
      float2 center = float2(bounds.origin.x, bounds.origin.y) + float2(bounds.size.width, bounds.size.height) / 2.;
      float2 d = position - center;
      float turn = atan2(d.x, -d.y) / (2.0 * M_PI_F);
      float t = fract(turn - background.gradient_angle_or_pattern_height / 360.0);
      color = gradient_color_at(background, t);
      break;
    }
    case 2: {
        float gradient_angle_or_pattern_height = background.gradient_angle_or_pattern_height;
        float pattern_width = (gradient_angle_or_pattern_height / 65535.0f) / 255.0f;
        float pattern_interval = fmod(gradient_angle_or_pattern_height, 65535.0f) / 255.0f;
        float pattern_height = pattern_width + pattern_interval;
        float stripe_angle = M_PI_F / 4.0;
        float pattern_period = pattern_height * sin(stripe_angle);
        float2x2 rotation = rotate2d(stripe_angle);
        float2 relative_position = position - float2(bounds.origin.x, bounds.origin.y);
        float2 rotated_point = rotation * relative_position;
        float pattern = fmod(rotated_point.x, pattern_period);
        float distance = min(pattern, pattern_period - pattern) - pattern_period * (pattern_width / pattern_height) /  2.0f;
        color = solid_color;
        color.a *= saturate(0.5 - distance);
        break;
    }
  }

  return color;
}

// gpuijs patch: CSS `backdrop-filter: blur()`. Each pass draws the rectangle `dst_*` of its
// target from the rectangle `src_*` of a source texture, reading only inside it (edge texels
// repeat beyond it), so scratch textures need no clearing. Mirrors `BackdropPass` in
// metal_renderer.rs: only float2s and floats, so both layouts agree.
struct BackdropPass {
  float2 dst_origin;
  float2 dst_size;
  float2 target_size;
  float2 src_origin;
  float2 src_size;
  float2 src_texture_size;
  // Source texels per target pixel.
  float2 scale;
  // Blur: one texel along the axis blurred.
  float2 direction;
  // Composite: the box, its corner radii (top left, top right) and (bottom right, bottom left).
  float2 bounds_origin;
  float2 bounds_size;
  float2 radii_top;
  float2 radii_bottom;
  // Blur: the standard deviation, in source texels.
  float sigma;
  float padding;
};

struct BackdropVertexOutput {
  float4 position [[position]];
};

vertex BackdropVertexOutput backdrop_vertex(
  uint unit_vertex_id [[vertex_id]],
  constant float2 *unit_vertices [[buffer(0)]],
  constant BackdropPass *pass [[buffer(1)]]
) {
  float2 position = pass->dst_origin + unit_vertices[unit_vertex_id] * pass->dst_size;
  float2 clip = position / pass->target_size * float2(2., -2.) + float2(-1., 1.);
  return BackdropVertexOutput{float4(clip, 0., 1.)};
}

// A point in source texels, kept inside the source rectangle, as texture coordinates.
float2 backdrop_coords(float2 texel, constant BackdropPass *pass) {
  float2 low = pass->src_origin + 0.5;
  float2 high = max(low, pass->src_origin + pass->src_size - 0.5);
  return clamp(texel, low, high) / pass->src_texture_size;
}

// Half the size: one bilinear tap between four texels averages them.
fragment float4 backdrop_downsample_fragment(
  BackdropVertexOutput input [[stage_in]],
  texture2d<float> source [[texture(0)]],
  constant BackdropPass *pass [[buffer(1)]]
) {
  constexpr sampler linear(mag_filter::linear, min_filter::linear);
  float2 texel = pass->src_origin + (input.position.xy - pass->dst_origin) * pass->scale;
  return source.sample(linear, backdrop_coords(texel, pass));
}

// One axis of a Gaussian out to 3 sigma. Each tap pair is read with one bilinear sample at
// their weighted midpoint, halving the reads.
fragment float4 backdrop_blur_fragment(
  BackdropVertexOutput input [[stage_in]],
  texture2d<float> source [[texture(0)]],
  constant BackdropPass *pass [[buffer(1)]]
) {
  constexpr sampler linear(mag_filter::linear, min_filter::linear);
  float2 center = pass->src_origin + (input.position.xy - pass->dst_origin);
  float k = -0.5 / (pass->sigma * pass->sigma);
  int radius = int(ceil(pass->sigma * 3.));
  float4 sum = source.sample(linear, backdrop_coords(center, pass));
  float total = 1.;
  for (int i = 1; i <= radius; i += 2) {
    float w1 = exp(k * float(i * i));
    float w2 = i < radius ? exp(k * float((i + 1) * (i + 1))) : 0.;
    float w = w1 + w2;
    float2 offset = pass->direction * ((float(i) * w1 + float(i + 1) * w2) / w);
    sum += (source.sample(linear, backdrop_coords(center + offset, pass)) +
            source.sample(linear, backdrop_coords(center - offset, pass))) * w;
    total += 2. * w;
  }
  return sum / total;
}

// The blurred texels stretched back over the box, inside its rounded corners. The pipeline
// mixes them in at the box's opacity (the blend color).
fragment float4 backdrop_composite_fragment(
  BackdropVertexOutput input [[stage_in]],
  texture2d<float> source [[texture(0)]],
  constant BackdropPass *pass [[buffer(1)]]
) {
  constexpr sampler linear(mag_filter::linear, min_filter::linear);
  Bounds_ScaledPixels bounds;
  bounds.origin.x = pass->bounds_origin.x;
  bounds.origin.y = pass->bounds_origin.y;
  bounds.size.width = pass->bounds_size.x;
  bounds.size.height = pass->bounds_size.y;
  Corners_ScaledPixels radii;
  radii.top_left = pass->radii_top.x;
  radii.top_right = pass->radii_top.y;
  radii.bottom_right = pass->radii_bottom.x;
  radii.bottom_left = pass->radii_bottom.y;
  if (quad_sdf(input.position.xy, bounds, radii) > 0.) {
    discard_fragment();
  }
  float2 texel = pass->src_origin + (input.position.xy - pass->dst_origin) * pass->scale;
  return source.sample(linear, backdrop_coords(texel, pass));
}
