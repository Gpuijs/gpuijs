// The scene's shaders: every primitive is an instance in one storage buffer per kind, drawn as a
// unit square (two triangles) cut to its content mask. Structs hold only 4-byte scalars, so their
// layout is the Rust `repr(C)` one (scene.rs, color.rs).

const PI = 3.1415926535897932;

struct Rect { x: f32, y: f32, w: f32, h: f32 }
struct Corners { top_left: f32, top_right: f32, bottom_right: f32, bottom_left: f32 }
struct Edges { top: f32, right: f32, bottom: f32, left: f32 }
struct Hsla { h: f32, s: f32, l: f32, a: f32 }
struct Mask { bounds: Rect, corner_radii: Corners }
struct Stop { color: Hsla, percentage: f32 }
struct Background {
  tag: u32,
  color_space: u32,
  solid: Hsla,
  angle: f32,
  colors: array<Stop, 8>,
  stop_count: u32,
  repeat: f32,
}
struct Tile { texture_index: u32, texture_kind: u32, id: u32, padding: u32, x: i32, y: i32, w: i32, h: i32 }

struct Globals { viewport: vec2f }
@group(0) @binding(0) var<uniform> globals: Globals;

@group(2) @binding(0) var atlas: texture_2d<f32>;
@group(2) @binding(1) var smooth_sampler: sampler;

fn unit(vertex: u32) -> vec2f {
  return vec2f(f32(vertex == 1u || vertex >= 4u), f32(vertex == 2u || vertex == 3u || vertex == 5u));
}

fn to_clip(position: vec2f) -> vec4f {
  return vec4f(position / globals.viewport * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.);
}

// A corner of `bounds` cut to `mask` (nothing, where they don't meet).
fn cut_corner(vertex: u32, bounds: Rect, mask: Rect) -> vec2f {
  let low = max(vec2f(bounds.x, bounds.y), vec2f(mask.x, mask.y));
  let high = max(low, min(vec2f(bounds.x + bounds.w, bounds.y + bounds.h), vec2f(mask.x + mask.w, mask.y + mask.h)));
  return mix(low, high, unit(vertex));
}

fn tile_coords(unit_position: vec2f, tile: Tile) -> vec2f {
  return (vec2f(f32(tile.x), f32(tile.y)) + unit_position * vec2f(f32(tile.w), f32(tile.h))) / vec2f(textureDimensions(atlas));
}

fn hsla_to_rgba(hsla: Hsla) -> vec4f {
  let h = hsla.h * 6.0;
  let c = (1.0 - abs(2.0 * hsla.l - 1.0)) * hsla.s;
  let x = c * (1.0 - abs(h % 2.0 - 1.0));
  let m = hsla.l - c / 2.0;
  var rgb = vec3f(c, 0., x);
  if (h >= 0. && h < 1.) { rgb = vec3f(c, x, 0.); }
  else if (h >= 1. && h < 2.) { rgb = vec3f(x, c, 0.); }
  else if (h >= 2. && h < 3.) { rgb = vec3f(0., c, x); }
  else if (h >= 3. && h < 4.) { rgb = vec3f(0., x, c); }
  else if (h >= 4. && h < 5.) { rgb = vec3f(x, 0., c); }
  return vec4f(rgb + m, hsla.a);
}

// https://bottosson.github.io/posts/oklab/#converting-from-linear-srgb-to-oklab
fn srgb_to_oklab(color: vec4f) -> vec4f {
  let c = pow(color.rgb, vec3f(2.2));
  let lms = pow(vec3f(
    0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b,
    0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b,
    0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b,
  ), vec3f(1. / 3.));
  return vec4f(
    0.2104542553 * lms.x + 0.7936177850 * lms.y - 0.0040720468 * lms.z,
    1.9779984951 * lms.x - 2.4285922050 * lms.y + 0.4505937099 * lms.z,
    0.0259040371 * lms.x + 0.7827717662 * lms.y - 0.8086757660 * lms.z,
    color.a,
  );
}

fn oklab_to_srgb(color: vec4f) -> vec4f {
  let l_ = color.r + 0.3963377774 * color.g + 0.2158037573 * color.b;
  let m_ = color.r - 0.1055613458 * color.g - 0.0638541728 * color.b;
  let s_ = color.r - 0.0894841775 * color.g - 1.2914855480 * color.b;
  let l = l_ * l_ * l_;
  let m = m_ * m_ * m_;
  let s = s_ * s_ * s_;
  let rgb = vec3f(
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
  );
  return vec4f(pow(max(rgb, vec3f(0.)), vec3f(1. / 2.2)), color.a);
}

// The color at `at` (0 at the start of the gradient line, 1 at its end) between the gradient's
// stops, interpolated in its color space.
fn gradient_color_at(background: Background, at: f32) -> vec4f {
  var stops = background.colors;
  let n = clamp(background.stop_count, 2u, 8u);
  var t = at;
  if (background.repeat > 0.) {
    t = fract(t / background.repeat);
  }
  var i = 0u;
  while (i + 2u < n && t > stops[i + 1u].percentage) {
    i++;
  }
  let a = stops[i];
  let b = stops[i + 1u];
  let s = clamp((t - a.percentage) / max(b.percentage - a.percentage, 1e-6), 0., 1.);
  let start = hsla_to_rgba(a.color);
  let end = hsla_to_rgba(b.color);
  if (background.color_space == 1u) {
    return oklab_to_srgb(mix(srgb_to_oklab(start), srgb_to_oklab(end), s));
  }
  return mix(start, end, s);
}

fn fill_color(background: Background, position: vec2f, bounds: Rect, solid: vec4f) -> vec4f {
  let half_size = vec2f(bounds.w, bounds.h) / 2.;
  let d = position - vec2f(bounds.x, bounds.y) - half_size;
  switch (background.tag) {
    // The CSS gradient line, through the center at the angle (clockwise from the top), as long as
    // the box's projection onto it, so its ends touch the corners.
    case 1u: {
      let angle = background.angle * (PI / 180.);
      let direction = vec2f(sin(angle), -cos(angle));
      let line = abs(bounds.w * direction.x) + abs(bounds.h * direction.y);
      return gradient_color_at(background, dot(d, direction) / max(line, 1e-6) + 0.5);
    }
    // Diagonal stripes.
    case 2u: {
      let width = (background.angle / 65535.) / 255.;
      let height = width + (background.angle % 65535.) / 255.;
      let period = height * sin(PI / 4.);
      let relative = position - vec2f(bounds.x, bounds.y);
      let pattern = ((relative.x + relative.y) * cos(PI / 4.)) % period;
      let distance = min(pattern, period - pattern) - period * (width / height) / 2.;
      return vec4f(solid.rgb, solid.a * saturate(0.5 - distance));
    }
    // Radial about the center, reaching the farthest corner as a circle or as an ellipse with the
    // box's proportions.
    case 3u: {
      if (background.angle > 0.5) {
        return gradient_color_at(background, length(d) / length(half_size));
      }
      return gradient_color_at(background, length(d / half_size) / 1.41421356);
    }
    // Conic about the center.
    case 4u: {
      return gradient_color_at(background, fract(atan2(d.x, -d.y) / (2. * PI) - background.angle / 360.));
    }
    default: { return solid; }
  }
}

fn pick_corner_radius(center_to_point: vec2f, radii: Corners) -> f32 {
  if (center_to_point.x < 0.) {
    return select(radii.bottom_left, radii.top_left, center_to_point.y < 0.);
  }
  return select(radii.bottom_right, radii.top_right, center_to_point.y < 0.);
}

fn quad_sdf_impl(corner_center_to_point: vec2f, corner_radius: f32) -> f32 {
  if (corner_radius == 0.) {
    return max(corner_center_to_point.x, corner_center_to_point.y);
  }
  return length(max(vec2f(0.), corner_center_to_point))
    + min(0., max(corner_center_to_point.x, corner_center_to_point.y))
    - corner_radius;
}

// Signed distance to a rounded box's edge: positive outside.
fn quad_sdf(position: vec2f, bounds: Rect, radii: Corners) -> f32 {
  let half_size = vec2f(bounds.w, bounds.h) / 2.;
  let center_to_point = position - vec2f(bounds.x, bounds.y) - half_size;
  let corner_radius = pick_corner_radius(center_to_point, radii);
  return quad_sdf_impl(abs(center_to_point) - half_size + corner_radius, corner_radius);
}

// A rounded content mask clips by coverage (the vertices are already cut to its box).
fn mask_alpha(position: vec2f, mask: Mask) -> f32 {
  let r = mask.corner_radii;
  if (r.top_left == 0. && r.top_right == 0. && r.bottom_right == 0. && r.bottom_left == 0.) {
    return 1.;
  }
  return saturate(0.5 - quad_sdf(position, mask.bounds, r));
}

fn over(below: vec4f, above: vec4f) -> vec4f {
  let alpha = above.a + below.a * (1. - above.a);
  return vec4f((above.rgb * above.a + below.rgb * below.a * (1. - above.a)) / alpha, alpha);
}

// ---- Quads

struct Quad {
  order: u32,
  border_style: u32,
  bounds: Rect,
  content_mask: Mask,
  background: Background,
  border_color: Hsla,
  corner_radii: Corners,
  border_widths: Edges,
}
@group(1) @binding(0) var<storage, read> quads: array<Quad>;

struct QuadVarying {
  @builtin(position) position: vec4f,
  @location(0) @interpolate(flat) id: u32,
  @location(1) @interpolate(flat) border_color: vec4f,
  @location(2) @interpolate(flat) solid: vec4f,
}

@vertex
fn quad_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) id: u32) -> QuadVarying {
  return QuadVarying(
    to_clip(cut_corner(vertex, quads[id].bounds, quads[id].content_mask.bounds)),
    id,
    hsla_to_rgba(quads[id].border_color),
    hsla_to_rgba(quads[id].background.solid),
  );
}

@fragment
fn quad_fragment(in: QuadVarying) -> @location(0) vec4f {
  let position = in.position.xy;
  let color = quad_color(in, position, quads[in.id]);
  return vec4f(color.rgb, color.a * mask_alpha(position, quads[in.id].content_mask));
}

fn quad_color(in: QuadVarying, position: vec2f, quad: Quad) -> vec4f {
  var background_color = in.solid;
  if (quad.background.tag != 0u) {
    background_color = fill_color(quad.background, position, quad.bounds, in.solid);
  }

  var unrounded = quad.corner_radii.top_left == 0.0 &&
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

  var size = vec2f(quad.bounds.w, quad.bounds.h);
  var half_size = size / 2.0;
  var point = position - vec2f(quad.bounds.x, quad.bounds.y);
  var center_to_point = point - half_size;

  // Signed distance field threshold for inclusion of pixels. 0.5 is the
  // minimum distance between the center of the pixel and the edge.
  var antialias_threshold = 0.5;

  // Radius of the nearest corner
  var corner_radius = pick_corner_radius(center_to_point, quad.corner_radii);

  // Width of the nearest borders
  var border = vec2f(
    select(quad.border_widths.right, quad.border_widths.left, center_to_point.x < 0.0),
    select(quad.border_widths.bottom, quad.border_widths.top, center_to_point.y < 0.0));

  // 0-width borders are reduced so that `inner_sdf >= antialias_threshold`.
  // The purpose of this is to not draw antialiasing pixels in this case.
  var reduced_border = vec2f(
    select(border.x, -antialias_threshold, border.x == 0.0),
    select(border.y, -antialias_threshold, border.y == 0.0));

  // Vector from the corner of the quad bounds to the point, after mirroring
  // the point into the bottom right quadrant. Both components are <= 0.
  var corner_to_point = abs(center_to_point) - half_size;

  // Vector from the point to the center of the rounded corner's circle, also
  // mirrored into bottom right quadrant.
  var corner_center_to_point = corner_to_point + corner_radius;

  // Whether the nearest point on the border is rounded
  var is_near_rounded_corner =
    corner_center_to_point.x >= 0.0 &&
    corner_center_to_point.y >= 0.0;

  // Vector from straight border inner corner to point.
  //
  // 0-width borders are turned into width -1 so that inner_sdf is > 1.0 near
  // the border. Without this, antialiasing pixels would be drawn.
  var straight_border_inner_corner_to_point = corner_to_point + reduced_border;

  // Whether the point is beyond the inner edge of the straight border
  var is_beyond_inner_straight_border =
    straight_border_inner_corner_to_point.x > 0.0 ||
    straight_border_inner_corner_to_point.y > 0.0;


  // Whether the point is far enough inside the quad, such that the pixels are
  // not affected by the straight border.
  var is_within_inner_straight_border =
    straight_border_inner_corner_to_point.x < -antialias_threshold &&
    straight_border_inner_corner_to_point.y < -antialias_threshold;

  // Fast path for points that must be part of the background
  if (is_within_inner_straight_border && !is_near_rounded_corner) {
    return background_color;
  }

  // Signed distance of the point to the outside edge of the quad's border
  var outer_sdf = quad_sdf_impl(corner_center_to_point, corner_radius);

  // Approximate signed distance of the point to the inside edge of the quad's
  // border. It is negative outside this edge (within the border), and
  // positive inside.
  //
  // This is not always an accurate signed distance:
  // * The rounded portions with varying border width use an approximation of
  //   nearest-point-on-ellipse.
  // * When it is quickly known to be outside the edge, -1.0 is used.
  var inner_sdf = 0.0;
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
    var ellipse_radii = max(vec2f(0.0), vec2f(corner_radius) - reduced_border);
    inner_sdf = quarter_ellipse_sdf(corner_center_to_point, ellipse_radii);
  }

  // Negative when inside the border
  var border_sdf = max(inner_sdf, outer_sdf);

  var color = background_color;
  if (border_sdf < antialias_threshold) {
    var border_color = in.border_color;

    // gpuijs patch: a double border keeps the outer and inner thirds of its width.
    if (quad.border_style == 3u) {
      var d_out = -outer_sdf;
      var band = d_out - inner_sdf;
      var gap = max(band / 3.0 - d_out, d_out - 2.0 * band / 3.0);
      border_color.a *= saturate(0.5 + gap);
    }

    // Dashed border logic when border_style == 1 (gpuijs patch: and dotted, 2)
    if (quad.border_style == 1u || quad.border_style == 2u) {
      // Position along the perimeter in "dash space", where each dash
      // period has length 1
      var t = 0.0;

      // Total number of dash periods, so that the dash spacing can be
      // adjusted to evenly divide it
      var max_t = 0.0;

      // Border width is proportional to dash size. This is the behavior
      // used by browsers, but also avoids dashes from different segments
      // overlapping when dash size is smaller than the border width.
      //
      // Dash pattern: (2 * border width) dash, (1 * border width) gap
      var dash_length_per_width = select(2.0, 1.0, quad.border_style == 2u);
      var dash_gap_per_width = 1.0;
      var dash_period_per_width = dash_length_per_width + dash_gap_per_width;

      // Since the dash size is determined by border width, the density of
      // dashes varies. Multiplying a pixel distance by this returns a
      // position in dash space - it has units (dash period / pixels). So
      // a dash velocity of (1 / 10) is 1 dash every 10 pixels.
      var dash_velocity = 0.0;

      // Dividing this by the border width gives the dash velocity
      var dv_numerator = 1.0 / dash_period_per_width;

      if (unrounded) {
        // When corners aren't rounded, the dashes are separately laid
        // out on each straight line, rather than around the whole
        // perimeter. This way each line starts and ends with a dash.
        var is_horizontal = corner_center_to_point.x < corner_center_to_point.y;

        // Choosing the right border width for dashed borders.
        // TODO: A better solution exists taking a look at the whole file.
        // this does not fix single dashed borders at the corners
        var dashed_border = vec2f(
        max(quad.border_widths.bottom, quad.border_widths.top),
        max(quad.border_widths.right, quad.border_widths.left));

        var border_width = select(dashed_border.y, dashed_border.x, is_horizontal);
        dash_velocity = dv_numerator / border_width;
        t = select(point.y, point.x, is_horizontal);
        t *= dash_velocity;
        max_t = select(size.y, size.x, is_horizontal);
        max_t *= dash_velocity;
      } else {
        // When corners are rounded, the dashes are laid out clockwise
        // around the whole perimeter.

        var r_tr = quad.corner_radii.top_right;
        var r_br = quad.corner_radii.bottom_right;
        var r_bl = quad.corner_radii.bottom_left;
        var r_tl = quad.corner_radii.top_left;

        var w_t = quad.border_widths.top;
        var w_r = quad.border_widths.right;
        var w_b = quad.border_widths.bottom;
        var w_l = quad.border_widths.left;

        // Straight side dash velocities
        var dv_t = select(dv_numerator / w_t, 0.0, w_t <= 0.0);
        var dv_r = select(dv_numerator / w_r, 0.0, w_r <= 0.0);
        var dv_b = select(dv_numerator / w_b, 0.0, w_b <= 0.0);
        var dv_l = select(dv_numerator / w_l, 0.0, w_l <= 0.0);

        // Straight side lengths in dash space
        var s_t = (size.x - r_tl - r_tr) * dv_t;
        var s_r = (size.y - r_tr - r_br) * dv_r;
        var s_b = (size.x - r_br - r_bl) * dv_b;
        var s_l = (size.y - r_bl - r_tl) * dv_l;

        var corner_dash_velocity_tr = corner_dash_velocity(dv_t, dv_r);
        var corner_dash_velocity_br = corner_dash_velocity(dv_b, dv_r);
        var corner_dash_velocity_bl = corner_dash_velocity(dv_b, dv_l);
        var corner_dash_velocity_tl = corner_dash_velocity(dv_t, dv_l);

        // Corner lengths in dash space
        var c_tr = r_tr * (PI / 2.0) * corner_dash_velocity_tr;
        var c_br = r_br * (PI / 2.0) * corner_dash_velocity_br;
        var c_bl = r_bl * (PI / 2.0) * corner_dash_velocity_bl;
        var c_tl = r_tl * (PI / 2.0) * corner_dash_velocity_tl;

        // Cumulative dash space upto each segment
        var upto_tr = s_t;
        var upto_r = upto_tr + c_tr;
        var upto_br = upto_r + s_r;
        var upto_b = upto_br + c_br;
        var upto_bl = upto_b + s_b;
        var upto_l = upto_bl + c_bl;
        var upto_tl = upto_l + s_l;
        max_t = upto_tl + c_tl;

        if (is_near_rounded_corner) {
          var radians = atan2(corner_center_to_point.y, corner_center_to_point.x);
          var corner_t = radians * corner_radius;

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
          var is_horizontal = corner_center_to_point.x < corner_center_to_point.y;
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

      var dash_length = dash_length_per_width / dash_period_per_width;
      var desired_dash_gap = dash_gap_per_width / dash_period_per_width;

      // Straight borders should start and end with a dash, so max_t is
      // reduced to cause this.
      max_t -= select(0.0, dash_length, unrounded);
      if (max_t >= 1.0) {
        // Adjust dash gap to evenly divide max_t
        var dash_count = floor(max_t);
        var dash_period = max_t / dash_count;
        border_color.a *= dash_alpha(t, dash_period, dash_length, dash_velocity,
                                     antialias_threshold);
      } else if (unrounded) {
        // When there isn't enough space for the full gap between the
        // two start / end dashes of a straight border, reduce gap to
        // make them fit.
        var dash_gap = max_t - dash_length;
        if (dash_gap > 0.0) {
          var dash_period = dash_length + dash_gap;
          border_color.a *= dash_alpha(t, dash_period, dash_length, dash_velocity,
                                       antialias_threshold);
        }
      }
    }

    // Blend the border on top of the background and then linearly interpolate
    // between the two as we slide inside the background.
    var blended_border = over(background_color, border_color);
    color = mix(background_color, blended_border,
                saturate(antialias_threshold - inner_sdf));
  }

  return color * vec4f(1.0, 1.0, 1.0, saturate(antialias_threshold - outer_sdf));
}

// The dash velocity of a corner given its two sides': the slower (larger dashes), or the only one
// (0 stands for a side without a border).
fn corner_dash_velocity(dv1: f32, dv2: f32) -> f32 {
  if (dv1 == 0.) { return dv2; }
  if (dv2 == 0.) { return dv1; }
  return min(dv1, dv2);
}

// `t` is within the dash when `t % period < length`.
fn dash_alpha(t: f32, period: f32, length: f32, dash_velocity: f32, antialias_threshold: f32) -> f32 {
  let half_period = period / 2.;
  let half_length = length / 2.;
  let centered = (t + half_period - half_length) % period - half_period;
  return saturate(antialias_threshold - (abs(centered) - half_length) / dash_velocity);
}

// Approximate distance to a quarter ellipse, enough for antialiasing: negative outside.
fn quarter_ellipse_sdf(position: vec2f, radii: vec2f) -> f32 {
  return (length(position / radii) - 1.) * (radii.x + radii.y) * -0.5;
}

// ---- Shadows

struct Shadow {
  order: u32,
  blur_radius: f32,
  bounds: Rect,
  corner_radii: Corners,
  content_mask: Mask,
  color: Hsla,
  inset: u32,
  clip_bounds: Rect,
  clip_radii: Corners,
}
@group(1) @binding(0) var<storage, read> shadows: array<Shadow>;

struct ColorVarying {
  @builtin(position) position: vec4f,
  @location(0) @interpolate(flat) id: u32,
  @location(1) @interpolate(flat) color: vec4f,
}

@vertex
fn shadow_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) id: u32) -> ColorVarying {
  let shadow = shadows[id];
  let margin = 3. * shadow.blur_radius;
  var bounds = Rect(shadow.bounds.x - margin, shadow.bounds.y - margin, shadow.bounds.w + 2. * margin, shadow.bounds.h + 2. * margin);
  // An inset shadow covers the padding box it is drawn inside.
  if (shadow.inset == 1u) {
    bounds = shadow.clip_bounds;
  }
  return ColorVarying(to_clip(cut_corner(vertex, bounds, shadow.content_mask.bounds)), id, hsla_to_rgba(shadow.color));
}

fn gaussian(x: f32, sigma: f32) -> f32 {
  return exp(-(x * x) / (2. * sigma * sigma)) / (sqrt(2. * PI) * sigma);
}

// Approximates the error function, for the Gaussian's integral.
fn erf(x: vec2f) -> vec2f {
  let s = sign(x);
  let a = abs(x);
  let r1 = 1. + (0.278393 + (0.230389 + (0.000972 + 0.078108 * a) * a) * a) * a;
  let r2 = r1 * r1;
  return s - s / (r2 * r2);
}

fn blur_along_x(x: f32, y: f32, sigma: f32, corner: f32, half_size: vec2f) -> f32 {
  let delta = min(half_size.y - corner - abs(y), 0.);
  let curved = half_size.x - corner + sqrt(max(0., corner * corner - delta * delta));
  let integral = 0.5 + 0.5 * erf((x + vec2f(-curved, curved)) * (sqrt(0.5) / sigma));
  return integral.y - integral.x;
}

@fragment
fn shadow_fragment(in: ColorVarying) -> @location(0) vec4f {
  let shadow = shadows[in.id];
  let position = in.position.xy;
  var alpha = 0.;
  if (shadow.blur_radius == 0.) {
    alpha = saturate(0.5 - quad_sdf(position, shadow.bounds, shadow.corner_radii));
  } else {
    let half_size = vec2f(shadow.bounds.w, shadow.bounds.h) / 2.;
    let point = position - vec2f(shadow.bounds.x, shadow.bounds.y) - half_size;
    let corner_radius = pick_corner_radius(point, shadow.corner_radii);
    // The signal is only non-zero in a limited range, so don't waste samples.
    let low = point.y - half_size.y;
    let high = point.y + half_size.y;
    let start = clamp(-3. * shadow.blur_radius, low, high);
    let end = clamp(3. * shadow.blur_radius, low, high);
    let step = (end - start) / 4.;
    var y = start + step * 0.5;
    for (var i = 0; i < 4; i++) {
      alpha += blur_along_x(point.x, point.y - y, shadow.blur_radius, corner_radius, half_size) * gaussian(y, shadow.blur_radius) * step;
      y += step;
    }
  }
  // Inset, the padding box is shaded wherever the blurred hole doesn't cover.
  if (shadow.inset == 1u) {
    alpha = saturate(0.5 - quad_sdf(position, shadow.clip_bounds, shadow.clip_radii)) * (1. - alpha);
  }
  // Hollow, the box that casts it is left out.
  if (shadow.inset == 2u) {
    alpha *= saturate(0.5 + quad_sdf(position, shadow.clip_bounds, shadow.clip_radii));
  }
  return vec4f(in.color.rgb, in.color.a * alpha * mask_alpha(position, shadow.content_mask));
}

// ---- Underlines

struct Underline {
  order: u32,
  pad: u32,
  bounds: Rect,
  content_mask: Mask,
  color: Hsla,
  thickness: f32,
  wavy: u32,
}
@group(1) @binding(0) var<storage, read> underlines: array<Underline>;

@vertex
fn underline_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) id: u32) -> ColorVarying {
  let underline = underlines[id];
  return ColorVarying(to_clip(cut_corner(vertex, underline.bounds, underline.content_mask.bounds)), id, hsla_to_rgba(underline.color));
}

@fragment
fn underline_fragment(in: ColorVarying) -> @location(0) vec4f {
  let underline = underlines[in.id];
  if (underline.wavy == 0u) {
    return in.color;
  }
  let height = underline.bounds.h;
  let half_thickness = underline.thickness * 0.5;
  let st = (in.position.xy - vec2f(underline.bounds.x, underline.bounds.y)) / height - vec2f(0., 0.5);
  let frequency = PI * 2. * underline.thickness / height;
  let amplitude = underline.thickness * 0.8 / height;
  let slope = cos(st.x * frequency) * amplitude * frequency;
  let distance = (st.y - sin(st.x * frequency) * amplitude) / sqrt(1. + slope * slope) * height;
  return vec4f(in.color.rgb, in.color.a * saturate(0.5 - max(-distance - half_thickness, distance - half_thickness)));
}

// ---- Glyphs and other one-color sprites

struct MonochromeSprite {
  order: u32,
  pad: u32,
  bounds: Rect,
  content_mask: Mask,
  color: Hsla,
  tile: Tile,
  // Row-major.
  rotation_scale: array<f32, 4>,
  translation: array<f32, 2>,
}
@group(1) @binding(0) var<storage, read> monochrome_sprites: array<MonochromeSprite>;

struct MonochromeVarying {
  @builtin(position) position: vec4f,
  @location(0) tile_position: vec2f,
  @location(1) @interpolate(flat) color: vec4f,
  @location(2) clip_distance: vec4f,
}

@vertex
fn monochrome_sprite_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) id: u32) -> MonochromeVarying {
  let sprite = monochrome_sprites[id];
  let at = vec2f(sprite.bounds.x, sprite.bounds.y) + unit(vertex) * vec2f(sprite.bounds.w, sprite.bounds.h);
  let m = sprite.rotation_scale;
  let moved = vec2f(at.x * m[0] + at.y * m[1], at.x * m[2] + at.y * m[3]) + vec2f(sprite.translation[0], sprite.translation[1]);
  let clip = sprite.content_mask.bounds;
  return MonochromeVarying(
    to_clip(moved),
    tile_coords(unit(vertex), sprite.tile),
    hsla_to_rgba(sprite.color),
    vec4f(moved.x - clip.x, clip.x + clip.w - moved.x, moved.y - clip.y, clip.y + clip.h - moved.y),
  );
}

@fragment
fn monochrome_sprite_fragment(in: MonochromeVarying) -> @location(0) vec4f {
  if (any(in.clip_distance < vec4f(0.))) {
    return vec4f(0.);
  }
  return vec4f(in.color.rgb, in.color.a * textureSampleLevel(atlas, smooth_sampler, in.tile_position, 0.).r);
}

// ---- Images and color glyphs

struct PolychromeSprite {
  order: u32,
  pad: u32,
  // A Rust bool: its other three bytes are padding.
  grayscale: u32,
  opacity: f32,
  bounds: Rect,
  content_mask: Mask,
  corner_radii: Corners,
  tile: Tile,
}
@group(1) @binding(0) var<storage, read> polychrome_sprites: array<PolychromeSprite>;

struct TextureVarying {
  @builtin(position) position: vec4f,
  @location(0) coords: vec2f,
  @location(1) @interpolate(flat) id: u32,
}

@vertex
fn polychrome_sprite_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) id: u32) -> TextureVarying {
  let sprite = polychrome_sprites[id];
  let at = cut_corner(vertex, sprite.bounds, sprite.content_mask.bounds);
  let within = (at - vec2f(sprite.bounds.x, sprite.bounds.y)) / vec2f(sprite.bounds.w, sprite.bounds.h);
  return TextureVarying(to_clip(at), tile_coords(within, sprite.tile), id);
}

@fragment
fn polychrome_sprite_fragment(in: TextureVarying) -> @location(0) vec4f {
  let sprite = polychrome_sprites[in.id];
  let position = in.position.xy;
  var color = textureSampleLevel(atlas, smooth_sampler, in.coords, 0.);
  if ((sprite.grayscale & 0xffu) != 0u) {
    color = vec4f(vec3f(dot(color.rgb, vec3f(0.2126, 0.7152, 0.0722))), color.a);
  }
  color.a *= sprite.opacity * saturate(0.5 - quad_sdf(position, sprite.bounds, sprite.corner_radii)) * mask_alpha(position, sprite.content_mask);
  return color;
}

// ---- Video frames, as a luma and a chroma plane

struct Surface { bounds: Rect, content_mask: Mask }
@group(1) @binding(0) var<storage, read> surfaces: array<Surface>;
@group(2) @binding(2) var chroma: texture_2d<f32>;

@vertex
fn surface_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) id: u32) -> TextureVarying {
  let bounds = surfaces[id].bounds;
  let at = cut_corner(vertex, bounds, surfaces[id].content_mask.bounds);
  return TextureVarying(to_clip(at), (at - vec2f(bounds.x, bounds.y)) / vec2f(bounds.w, bounds.h), id);
}

@fragment
fn surface_fragment(in: TextureVarying) -> @location(0) vec4f {
  let y = textureSampleLevel(atlas, smooth_sampler, in.coords, 0.).r;
  let c = textureSampleLevel(chroma, smooth_sampler, in.coords, 0.).rg - 0.5;
  return vec4f(y + 1.402 * c.y, y - 0.3441 * c.x - 0.7141 * c.y, y + 1.772 * c.x, 1.);
}

// ---- Paths: drawn together with 4x antialiasing into a texture, then that is drawn

struct PathFill { bounds: Rect, color: Background }
@group(1) @binding(0) var<storage, read> path_fills: array<PathFill>;

struct PathVarying {
  @builtin(position) position: vec4f,
  @location(0) st: vec2f,
  @location(1) @interpolate(flat) id: u32,
}

@vertex
fn path_vertex(@location(0) xy: vec2f, @location(1) st: vec2f, @location(2) id: u32) -> PathVarying {
  return PathVarying(to_clip(xy), st, id);
}

@fragment
fn path_fragment(in: PathVarying) -> @location(0) vec4f {
  let dx = dpdx(in.st);
  let dy = dpdy(in.st);
  let fill = path_fills[in.id];
  let position = in.position.xy;
  let low = vec2f(fill.bounds.x, fill.bounds.y);
  if (any(position < low) || any(position > low + vec2f(fill.bounds.w, fill.bounds.h))) {
    return vec4f(0.);
  }
  // Curves are triangles whose `st` is inside where s² < t.
  var alpha = 1.;
  if (length(vec2f(dx.x, dy.x)) >= 0.001) {
    let gradient = vec2f(2. * in.st.x * dx.x - dx.y, 2. * in.st.x * dy.x - dy.y);
    alpha = saturate(0.5 - (in.st.x * in.st.x - in.st.y) / length(gradient));
  }
  let color = fill_color(fill.color, position, fill.bounds, hsla_to_rgba(fill.color.solid));
  return vec4f(color.rgb * color.a, color.a) * alpha;
}

@group(1) @binding(0) var<storage, read> path_sprites: array<Rect>;

@vertex
fn path_sprite_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) id: u32) -> @builtin(position) vec4f {
  let bounds = path_sprites[id];
  return to_clip(vec2f(bounds.x, bounds.y) + unit(vertex) * vec2f(bounds.w, bounds.h));
}

// The same pixel of the texture, which is as large as the window.
@fragment
fn copy_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
  return textureLoad(atlas, vec2u(position.xy), 0);
}

// The whole window, for egui's paint callback.
@vertex
fn window_vertex(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4f {
  return vec4f(unit(vertex) * 2. - 1., 0., 1.);
}

// The window's pixels moved, for a scroll.
@group(1) @binding(0) var<uniform> shift: vec4i;

@fragment
fn shift_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
  return textureLoad(atlas, vec2i(position.xy) - shift.xy, 0);
}

// ---- Groups: a group's premultiplied pixels (the whole window's), moved by its transform,
// recolored by CSS `filter`'s color matrix (on unpremultiplied color), and faded.

struct Group {
  rows: mat4x4f,
  offset: vec4f,
  rotation_scale: vec4f,
  translation: vec2f,
  opacity: f32,
}
@group(1) @binding(0) var<uniform> group: Group;

@vertex
fn group_vertex(@builtin(vertex_index) vertex: u32) -> TextureVarying {
  let at = unit(vertex) * globals.viewport;
  let m = group.rotation_scale;
  return TextureVarying(to_clip(vec2f(dot(m.xy, at), dot(m.zw, at)) + group.translation), unit(vertex), 0u);
}

@fragment
fn group_fragment(in: TextureVarying) -> @location(0) vec4f {
  let pixel = textureSampleLevel(atlas, smooth_sampler, in.coords, 0.);
  var color = vec4f(0.);
  if (pixel.a > 0.) {
    color = vec4f(pixel.rgb / pixel.a, pixel.a);
  }
  // (`rows` holds a row in each column.)
  let out = saturate(color * group.rows + group.offset);
  return vec4f(out.rgb * out.a, out.a) * group.opacity;
}

// ---- CSS `backdrop-filter: blur()`. Each pass draws the rectangle `dst_*` of its target from the
// rectangle `src_*` of a source texture, reading only inside it (edge texels repeat beyond it),
// so scratch textures need no clearing.

struct Blur {
  dst_origin: vec2f,
  dst_size: vec2f,
  target_size: vec2f,
  src_origin: vec2f,
  src_size: vec2f,
  src_texture_size: vec2f,
  // Source texels per target pixel.
  scale: vec2f,
  // One texel along the axis blurred.
  direction: vec2f,
  // Composite: the box and its corner radii (as `Corners`).
  bounds: vec4f,
  radii: vec4f,
  // The standard deviation, in source texels.
  sigma: f32,
}
@group(1) @binding(0) var<uniform> blur: Blur;

@vertex
fn blur_vertex(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4f {
  return vec4f((blur.dst_origin + unit(vertex) * blur.dst_size) / blur.target_size * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.);
}

// A source texel, from inside the source rectangle.
fn blur_read(texel: vec2f) -> vec4f {
  let low = blur.src_origin + 0.5;
  let high = max(low, blur.src_origin + blur.src_size - 0.5);
  return textureSampleLevel(atlas, smooth_sampler, clamp(texel, low, high) / blur.src_texture_size, 0.);
}

// Half the size: one bilinear tap between four texels averages them.
@fragment
fn downsample_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
  return blur_read(blur.src_origin + (position.xy - blur.dst_origin) * blur.scale);
}

// One axis of a Gaussian out to 3 sigma. Each tap pair is read with one bilinear sample at their
// weighted midpoint, halving the reads.
@fragment
fn blur_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
  let center = blur.src_origin + position.xy - blur.dst_origin;
  let k = -0.5 / (blur.sigma * blur.sigma);
  let radius = i32(ceil(blur.sigma * 3.));
  var sum = blur_read(center);
  var total = 1.;
  for (var i = 1; i <= radius; i += 2) {
    let w1 = exp(k * f32(i * i));
    let w2 = select(0., exp(k * f32((i + 1) * (i + 1))), i < radius);
    let w = w1 + w2;
    let offset = blur.direction * ((f32(i) * w1 + f32(i + 1) * w2) / w);
    sum += (blur_read(center + offset) + blur_read(center - offset)) * w;
    total += 2. * w;
  }
  return sum / total;
}

// The blurred texels stretched back over the box, inside its rounded corners. The pipeline mixes
// them in at the box's opacity (the blend constant).
@fragment
fn blur_composite_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
  let b = blur.bounds;
  let r = blur.radii;
  if (quad_sdf(position.xy, Rect(b.x, b.y, b.z, b.w), Corners(r.x, r.y, r.z, r.w)) > 0.) {
    discard;
  }
  return blur_read(blur.src_origin + (position.xy - blur.dst_origin) * blur.scale);
}
