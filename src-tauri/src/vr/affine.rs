//! Rigid 3x4 transforms, in the layout OpenVR uses for `HmdMatrix34_t`.
//!
//! A `HmdMatrix34_t` is a 3x4 row-major affine transform: the left 3x3 is
//! rotation (or any linear part) and the last column is translation. This
//! module only needs the rigid case — rotation plus translation, no scale — so
//! inverting is a transpose of the rotation rather than a general inverse.
//!
//! Keeping this separate from the OpenVR binding means the matrix maths can be
//! tested without a headset, which matters because a sign or order mistake here
//! produces a panel that drifts, spins, or vanishes rather than an error.

/// A 3x4 row-major rigid transform.
pub type Matrix34 = [[f32; 4]; 3];

/// The identity transform.
pub const IDENTITY: Matrix34 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
];

/// `a * b`, i.e. apply `b` first and then `a`.
pub fn multiply(a: &Matrix34, b: &Matrix34) -> Matrix34 {
    let mut out = [[0.0f32; 4]; 3];
    for (row, line) in out.iter_mut().enumerate() {
        for (col, cell) in line.iter_mut().take(3).enumerate() {
            *cell = (0..3).map(|k| a[row][k] * b[k][col]).sum();
        }
        // Translation: rotate b's translation by a, then add a's own.
        line[3] = a[row][3] + (0..3).map(|k| a[row][k] * b[k][3]).sum::<f32>();
    }
    out
}

/// The inverse of a rigid transform: `inverse(m) * m == IDENTITY`.
///
/// Valid only for rotation-plus-translation. A transform with scale would need
/// a real inverse, and silently transposing it would give a wrong result, so
/// this is documented rather than generalised for a case nothing needs.
pub fn inverse(m: &Matrix34) -> Matrix34 {
    let mut out = IDENTITY;
    // Transpose the rotation.
    for row in 0..3 {
        for col in 0..3 {
            out[row][col] = m[col][row];
        }
    }
    // Negate and rotate the translation.
    for row in 0..3 {
        out[row][3] = -(0..3).map(|k| out[row][k] * m[k][3]).sum::<f32>();
    }
    out
}

/// A pure translation.
pub fn translation(x: f32, y: f32, z: f32) -> Matrix34 {
    [
        [1.0, 0.0, 0.0, x],
        [0.0, 1.0, 0.0, y],
        [0.0, 0.0, 1.0, z],
    ]
}

/// Where a ray crosses a panel's visible face.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RayHit {
    /// Texture-space position, `0..1` with the origin at the top-left, ready to
    /// scale to pixels for [`super::layout::Layout::hit`].
    pub u: f32,
    pub v: f32,
    /// Distance along the ray, in metres. Used to pick the nearer of two
    /// controllers both aimed at the panel.
    pub distance: f32,
}

/// Intersect a world-space ray with a panel's visible face.
///
/// The panel is a one-sided rectangle in its own `z = 0` plane: `+Z` is the
/// visible face, `x` spans `[-half_width, half_width]` and `y` spans
/// `[-half_height, half_height]`. A ray is rejected when it runs parallel to
/// the face, when it would arrive from behind, or when it lands outside the
/// rectangle.
///
/// The maths happens in the panel's own frame, where the plane test is a single
/// division and the rectangle test is two comparisons.
pub fn intersect_panel(
    panel_world: &Matrix34,
    origin: [f32; 3],
    direction: [f32; 3],
    half_width: f32,
    half_height: f32,
) -> Option<RayHit> {
    let to_local = inverse(panel_world);
    let ray_origin = transform_point(&to_local, origin);
    let ray_direction = transform_vector(&to_local, direction);

    // Must be travelling towards the face, from in front of it. A ray that runs
    // parallel, or meets the back, is not pointing at anything the user can see.
    if ray_direction[2] >= -1e-6 || ray_origin[2] <= 0.0 {
        return None;
    }

    let distance = -ray_origin[2] / ray_direction[2];
    if distance <= 0.0 {
        return None;
    }

    let local_x = ray_origin[0] + ray_direction[0] * distance;
    let local_y = ray_origin[1] + ray_direction[1] * distance;
    if local_x.abs() > half_width || local_y.abs() > half_height {
        return None;
    }

    // Texture rows run downwards and the panel's `+Y` runs up, so `v` is
    // flipped against `y`; `u` follows `x` directly.
    Some(RayHit {
        u: local_x / (half_width * 2.0) + 0.5,
        v: 0.5 - local_y / (half_height * 2.0),
        // The direction is in panel units, so scale back to metres.
        distance: distance * magnitude(direction),
    })
}

/// Length of a vector.
pub fn magnitude(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

/// A tracked device's pointing direction: its own `-Z`.
///
/// OpenVR controllers point along `-Z`; their `+Z` points back at the wearer,
/// which is why the panel's face (also `+Z`) reads correctly with no rotation.
pub fn pointing_direction(device_world: &Matrix34) -> [f32; 3] {
    [
        -device_world[0][2],
        -device_world[1][2],
        -device_world[2][2],
    ]
}

/// The origin of a tracked device's pose.
pub fn origin_of(device_world: &Matrix34) -> [f32; 3] {
    [device_world[0][3], device_world[1][3], device_world[2][3]]
}

/// A controller's pointing direction, trimmed by an elevation offset.
///
/// The raw `-Z` of the pose is not quite where the controller *looks*: SteamVR
/// aims its own laser off a render-model "tip" component that is rotated
/// relative to the pose, and non-native controllers (a Quest through Virtual
/// Desktop) are tilted furthest from it. The dot therefore reads high or low
/// against the hand unless it is corrected.
///
/// `trim` is a rotation about the controller's own `X` axis, so it stays a pure
/// elevation change however the hand is rolled. Negative aims down. Rotating
/// `(0, 0, -1)` about `+X` by a positive angle lifts it (`y` becomes positive),
/// which fixes the sign: to bring a high dot down, pass a negative trim.
pub fn aim_direction(device_world: &Matrix34, trim: f32) -> [f32; 3] {
    let forward = pointing_direction(device_world);
    if trim == 0.0 {
        return forward;
    }
    // The controller's own +X, normalised. The pose is rigid, so it is already
    // unit length, but normalising keeps the maths honest if a runtime is not.
    let axis = [device_world[0][0], device_world[1][0], device_world[2][0]];
    let axis_len = magnitude(axis);
    if axis_len < 1e-6 {
        return forward;
    }
    let axis = [
        axis[0] / axis_len,
        axis[1] / axis_len,
        axis[2] / axis_len,
    ];

    // Rodrigues, simplified by `forward` being perpendicular to `axis` in an
    // orthonormal pose: the `axis * (axis . forward)` term vanishes.
    let (sin, cos) = trim.sin_cos();
    let cross = [
        axis[1] * forward[2] - axis[2] * forward[1],
        axis[2] * forward[0] - axis[0] * forward[2],
        axis[0] * forward[1] - axis[1] * forward[0],
    ];
    [
        forward[0] * cos + cross[0] * sin,
        forward[1] * cos + cross[1] * sin,
        forward[2] * cos + cross[2] * sin,
    ]
}

/// Convert a point on the panel, in pixels, to an offset from its centre in
/// metres.
///
/// Pixels are measured from the texture's top-left; the panel's own frame has
/// its origin at the centre with `+Y` up, so this flips the vertical axis and
/// rescales. `z` is left at zero for the caller to place.
pub fn pixels_to_local(x: f32, y: f32, width: f32, height: f32, panel_width: f32) -> [f32; 3] {
    let panel_height = panel_width * height / width;
    [
        (x / width - 0.5) * panel_width,
        (0.5 - y / height) * panel_height,
        0.0,
    ]
}

/// Transform a point (translation applies).
pub fn transform_point(m: &Matrix34, point: [f32; 3]) -> [f32; 3] {
    let mut out = [0.0f32; 3];
    for (row, value) in out.iter_mut().enumerate() {
        *value = m[row][3] + (0..3).map(|k| m[row][k] * point[k]).sum::<f32>();
    }
    out
}

/// Transform a direction (translation does not apply).
pub fn transform_vector(m: &Matrix34, vector: [f32; 3]) -> [f32; 3] {
    let mut out = [0.0f32; 3];
    for (row, value) in out.iter_mut().enumerate() {
        *value = (0..3).map(|k| m[row][k] * vector[k]).sum::<f32>();
    }
    out
}

/// Distance between two points.
pub fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// A rectangle in a panel's own plane, with a little slack around it.
///
/// The panel spans `x` in `[-half_width, half_width]` and `y` in
/// `[-half_height, half_height]` around its origin, with `z` as the face
/// normal. Grabbing is a question of whether a point lies inside that rectangle
/// (plus `margin`) and close to its plane (within `depth`), which is far more
/// natural than a sphere around the centre: the panel is wide and short, and a
/// radius large enough to cover its ends would also grab things a long way off
/// its face.
pub struct PanelBounds {
    pub half_width: f32,
    pub half_height: f32,
    /// Slack beyond the edges, so the edges themselves are easy to catch.
    pub margin: f32,
    /// How far off the panel's plane still counts, in metres.
    pub depth: f32,
}

impl PanelBounds {
    /// Whether `point` (in world space) is inside this panel.
    pub fn contains(&self, panel_world: &Matrix34, point: [f32; 3]) -> bool {
        // Move the point into the panel's own frame, where the test is a pair
        // of absolute comparisons instead of an oriented-box test.
        let local = transform_point(&inverse(panel_world), point);
        local[0].abs() <= self.half_width + self.margin
            && local[1].abs() <= self.half_height + self.margin
            && local[2].abs() <= self.depth
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn translation(x: f32, y: f32, z: f32) -> Matrix34 {
        [
            [1.0, 0.0, 0.0, x],
            [0.0, 1.0, 0.0, y],
            [0.0, 0.0, 1.0, z],
        ]
    }

    fn rotation_y(radians: f32) -> Matrix34 {
        let (sin, cos) = radians.sin_cos();
        [
            [cos, 0.0, sin, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [-sin, 0.0, cos, 0.0],
        ]
    }

    fn assert_close(a: &Matrix34, b: &Matrix34) {
        for row in 0..3 {
            for col in 0..4 {
                assert!(
                    (a[row][col] - b[row][col]).abs() < 1e-5,
                    "row {row} col {col}: {} != {}",
                    a[row][col],
                    b[row][col]
                );
            }
        }
    }

    #[test]
    fn identity_leaves_a_matrix_unchanged() {
        let m = rotation_y(0.7);
        assert_close(&multiply(&IDENTITY, &m), &m);
        assert_close(&multiply(&m, &IDENTITY), &m);
    }

    #[test]
    fn multiplying_by_the_inverse_gives_identity() {
        let m = multiply(&rotation_y(0.9), &translation(1.0, 2.0, -3.0));
        assert_close(&multiply(&m, &inverse(&m)), &IDENTITY);
        assert_close(&multiply(&inverse(&m), &m), &IDENTITY);
    }

    #[test]
    fn a_translation_composes_additively() {
        let sum = multiply(&translation(1.0, 0.0, 0.0), &translation(0.0, 2.0, 0.0));
        assert_eq!(sum[0][3], 1.0);
        assert_eq!(sum[1][3], 2.0);
        assert_eq!(sum[2][3], 0.0);
    }

    #[test]
    fn a_rotation_turns_the_forward_axis() {
        // Rotating -90 degrees about Y sends +Z to -X.
        let turned = rotation_y(-std::f32::consts::FRAC_PI_2);
        let forward = transform_vector(&turned, [0.0, 0.0, 1.0]);
        assert!((forward[0] + 1.0).abs() < 1e-5, "{forward:?}");
        assert!(forward[2].abs() < 1e-5, "{forward:?}");
    }

    #[test]
    fn transform_point_applies_translation_but_vector_does_not() {
        let m = translation(0.0, 5.0, 0.0);
        assert_eq!(transform_point(&m, [0.0, 0.0, 0.0]), [0.0, 5.0, 0.0]);
        assert_eq!(transform_vector(&m, [0.0, 0.0, 0.0]), [0.0, 0.0, 0.0]);
    }

    /// The move that makes grabbing work: a panel parented to the left hand is
    /// moved to a new parent-relative offset derived from the right hand's pose.
    #[test]
    fn a_grab_keeps_the_panel_where_the_hand_left_it() {
        // Panel currently 0.2 m in front of the left hand.
        let left_hand = rotation_y(0.3);
        let offset = translation(0.0, 0.1, -0.2);
        let panel_world = multiply(&left_hand, &offset);

        // Right hand grabs it, at a different place and orientation.
        let right_hand = multiply(&rotation_y(-1.1), &translation(0.4, 1.2, -0.5));

        // Express the panel relative to the new hand, then rebuild it from that
        // hand: the world position must come back unchanged.
        let new_offset = multiply(&inverse(&right_hand), &panel_world);
        let rebuilt = multiply(&right_hand, &new_offset);

        assert_close(&rebuilt, &panel_world);
    }

    #[test]
    fn distance_is_euclidean() {
        assert!((distance([0.0, 0.0, 0.0], [3.0, 4.0, 0.0]) - 5.0).abs() < 1e-5);
        assert_eq!(distance([1.0, 1.0, 1.0], [1.0, 1.0, 1.0]), 0.0);
    }

    fn bounds() -> PanelBounds {
        PanelBounds {
            half_width: 0.25,
            half_height: 0.14,
            margin: 0.03,
            depth: 0.06,
        }
    }

    #[test]
    fn the_panel_centre_is_inside_its_bounds() {
        assert!(bounds().contains(&IDENTITY, [0.0, 0.0, 0.0]));
    }

    #[test]
    fn the_whole_face_counts_not_just_the_centre() {
        // Near the far corner of a 0.5 x 0.28 m panel: a sphere around the
        // centre would need a 0.29 m radius to reach here, which is why the
        // rectangle test exists.
        assert!(bounds().contains(&IDENTITY, [0.24, 0.13, 0.0]));
        assert!(bounds().contains(&IDENTITY, [-0.24, -0.13, 0.0]));
    }

    #[test]
    fn just_beyond_the_edge_does_not_count() {
        assert!(!bounds().contains(&IDENTITY, [0.30, 0.0, 0.0]));
        assert!(!bounds().contains(&IDENTITY, [0.0, 0.20, 0.0]));
    }

    #[test]
    fn a_point_well_off_the_face_does_not_count() {
        // Directly in front of the panel but 20 cm away: inside the rectangle
        // in x and y, but nowhere near the surface.
        assert!(!bounds().contains(&IDENTITY, [0.0, 0.0, 0.20]));
    }

    #[test]
    fn bounds_follow_the_panel_when_it_moves_and_turns() {
        // `multiply(a, b)` applies `b` first, so this rotates then translates.
        let panel = multiply(&translation(1.0, 0.0, 0.0), &rotation_y(std::f32::consts::FRAC_PI_2));
        // Rotated a quarter turn about Y, the panel's width now lies along Z.
        assert!(bounds().contains(&panel, [1.0, 0.0, 0.20]));
        // The old width direction is now the normal, so it is out of reach.
        assert!(!bounds().contains(&panel, [1.20, 0.0, 0.0]));
    }

    // --- ray casting -------------------------------------------------------

    /// A ray one metre in front of the panel, aimed straight back at it.
    fn at_panel(x: f32, y: f32) -> ([f32; 3], [f32; 3]) {
        ([x, y, 1.0], [0.0, 0.0, -1.0])
    }

    #[test]
    fn a_ray_through_the_centre_lands_on_0_5_0_5() {
        let (origin, direction) = at_panel(0.0, 0.0);
        let hit = intersect_panel(&IDENTITY, origin, direction, 0.25, 0.14).expect("centre hit");
        assert!((hit.u - 0.5).abs() < 1e-5, "u = {}", hit.u);
        assert!((hit.v - 0.5).abs() < 1e-5, "v = {}", hit.v);
        assert!((hit.distance - 1.0).abs() < 1e-5, "distance = {}", hit.distance);
    }

    /// The texture's top-left is `(0, 0)` and the panel's `+Y` points up, so a
    /// ray above the centre must land in the top half of the texture.
    #[test]
    fn v_is_flipped_against_the_panels_up_axis() {
        let (origin, direction) = at_panel(0.0, 0.07);
        let top = intersect_panel(&IDENTITY, origin, direction, 0.25, 0.14).expect("upper hit");
        let (origin, direction) = at_panel(0.0, -0.07);
        let bottom = intersect_panel(&IDENTITY, origin, direction, 0.25, 0.14).expect("lower hit");
        assert!(top.v < 0.5, "above centre should be in the top half, got {}", top.v);
        assert!(bottom.v > 0.5, "below centre should be in the bottom half, got {}", bottom.v);
    }

    #[test]
    fn u_runs_left_to_right() {
        let (origin, direction) = at_panel(-0.24, 0.0);
        let left = intersect_panel(&IDENTITY, origin, direction, 0.25, 0.14).expect("left hit");
        let (origin, direction) = at_panel(0.24, 0.0);
        let right = intersect_panel(&IDENTITY, origin, direction, 0.25, 0.14).expect("right hit");
        assert!(left.u < 0.1, "left edge should be near u=0, got {}", left.u);
        assert!(right.u > 0.9, "right edge should be near u=1, got {}", right.u);
    }

    #[test]
    fn a_ray_outside_the_rectangle_misses() {
        let (origin, direction) = at_panel(0.40, 0.0);
        assert!(intersect_panel(&IDENTITY, origin, direction, 0.25, 0.14).is_none());
        let (origin, direction) = at_panel(0.0, 0.40);
        assert!(intersect_panel(&IDENTITY, origin, direction, 0.25, 0.14).is_none());
    }

    #[test]
    fn the_back_of_the_panel_is_not_clickable() {
        // Standing behind it and pointing forwards: the face is one-sided.
        let hit = intersect_panel(&IDENTITY, [0.0, 0.0, -1.0], [0.0, 0.0, 1.0], 0.25, 0.14);
        assert!(hit.is_none(), "a ray hitting the back must not count");
    }

    #[test]
    fn a_ray_pointing_away_or_parallel_does_not_hit() {
        let away = intersect_panel(&IDENTITY, [0.0, 0.0, 1.0], [0.0, 0.0, 1.0], 0.25, 0.14);
        assert!(away.is_none());
        let sideways = intersect_panel(&IDENTITY, [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 0.25, 0.14);
        assert!(sideways.is_none());
    }

    #[test]
    fn the_hit_follows_a_turned_panel() {
        // A quarter turn about Y makes the panel's face point along +X.
        let panel = rotation_y(std::f32::consts::FRAC_PI_2);
        let hit = intersect_panel(&panel, [1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], 0.25, 0.14)
            .expect("hit the turned face");
        assert!((hit.u - 0.5).abs() < 1e-5, "u = {}", hit.u);
        assert!((hit.v - 0.5).abs() < 1e-5, "v = {}", hit.v);
    }

    #[test]
    fn the_distance_is_in_metres() {
        // A direction twice as long must still report the real distance.
        let hit = intersect_panel(&IDENTITY, [0.0, 0.0, 3.0], [0.0, 0.0, -2.0], 0.25, 0.14)
            .expect("hit");
        assert!((hit.distance - 3.0).abs() < 1e-5, "distance = {}", hit.distance);
    }

    /// The ray test and the pixel conversion agree: a pixel converted to an
    /// offset and then hit by a ray comes back as the same pixel.
    #[test]
    fn a_pixel_and_a_ray_agree() {
        let (width, height) = (1024.0_f32, 576.0_f32);
        let local = pixels_to_local(210.0, 470.0, width, height, 0.5);
        let hit = intersect_panel(
            &IDENTITY,
            [local[0], local[1], 1.0],
            [0.0, 0.0, -1.0],
            0.25,
            0.5 * height / width * 0.5,
        )
        .expect("round trip hit");
        assert!((hit.u * width - 210.0).abs() < 1e-2, "x = {}", hit.u * width);
        assert!((hit.v * height - 470.0).abs() < 1e-2, "y = {}", hit.v * height);
    }

    /// A controller points along its own `-Z`, which is the negated third
    /// column of its pose.
    #[test]
    fn a_device_points_along_its_negative_z() {
        let pose = translation(0.1, 1.2, -0.3);
        assert_eq!(origin_of(&pose), [0.1, 1.2, -0.3]);
        assert_eq!(pointing_direction(&pose), [-0.0, -0.0, -1.0]);
    }

    /// The aim trim must be an elevation change, not a random rotation: a
    /// positive trim lifts the ray, a negative one drops it, and neither
    /// changes its length.
    #[test]
    fn the_aim_trim_lifts_and_drops_the_ray() {
        let pose = translation(0.0, 1.0, 0.0);

        // Untrimmed, a controller in identity points level along -Z.
        assert!(aim_direction(&pose, 0.0)[1].abs() < 1e-6);

        let lifted = aim_direction(&pose, 0.2);
        assert!(lifted[1] > 0.15, "a positive trim should aim up: {lifted:?}");
        assert!(
            (magnitude(lifted) - 1.0).abs() < 1e-5,
            "trim must not scale the ray: {lifted:?}"
        );

        let dropped = aim_direction(&pose, -0.2);
        assert!(dropped[1] < -0.15, "a negative trim should aim down: {dropped:?}");
        assert!(
            (magnitude(dropped) - 1.0).abs() < 1e-5,
            "trim must not scale the ray: {dropped:?}"
        );
    }

    /// The trim follows the hand: it is applied about the controller's own
    /// axis, so a rolled controller gets the same correction relative to the
    /// hand rather than a different one in world space. The invariant is the
    /// angle between the raw and trimmed ray, and that the swing stays in the
    /// plane the controller's own `X` normal defines.
    #[test]
    fn the_aim_trim_is_relative_to_the_controller() {
        let poses: [Matrix34; 2] = [
            // Held upright.
            translation(0.0, 1.0, 0.0),
            // Rolled 90 degrees about the controller's own Z, which turns its
            // X axis from world +X to world +Y.
            [
                [0.0, -1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0, 1.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
        ];

        for pose in poses {
            let raw = pointing_direction(&pose);
            let trimmed = aim_direction(&pose, 0.25);

            // The correction is exactly the requested angle, whatever the roll.
            let dot = raw[0] * trimmed[0] + raw[1] * trimmed[1] + raw[2] * trimmed[2];
            let swept = dot.clamp(-1.0, 1.0).acos();
            assert!(
                (swept - 0.25).abs() < 1e-4,
                "trim swept {swept} rad, expected 0.25"
            );

            // ...and it stays perpendicular to the controller's own X, so it is
            // a pure elevation change in the hand's frame.
            let axis = [pose[0][0], pose[1][0], pose[2][0]];
            let along = trimmed[0] * axis[0] + trimmed[1] * axis[1] + trimmed[2] * axis[2];
            assert!(along.abs() < 1e-4, "trim leaked along the roll axis: {along}");
        }
    }

    // --- panel geometry ----------------------------------------------------

    #[test]
    fn the_panel_centre_is_the_origin_in_pixels() {
        let centre = pixels_to_local(512.0, 288.0, 1024.0, 576.0, 0.5);
        assert!(centre[0].abs() < 1e-6 && centre[1].abs() < 1e-6, "{centre:?}");
    }

    #[test]
    fn the_pixel_corners_map_to_the_panel_corners() {
        let (width, height) = (1024.0_f32, 576.0_f32);
        let top_left = pixels_to_local(0.0, 0.0, width, height, 0.5);
        let bottom_right = pixels_to_local(width, height, width, height, 0.5);
        // Left of centre, and above it.
        assert!((top_left[0] + 0.25).abs() < 1e-6, "{top_left:?}");
        assert!((top_left[1] - 0.140625).abs() < 1e-6, "{top_left:?}");
        // The opposite corner, mirrored.
        assert!((bottom_right[0] - 0.25).abs() < 1e-6, "{bottom_right:?}");
        assert!((bottom_right[1] + 0.140625).abs() < 1e-6, "{bottom_right:?}");
    }

    #[test]
    fn pixels_to_local_leaves_the_caller_to_place_the_depth() {
        assert_eq!(pixels_to_local(512.0, 288.0, 1024.0, 576.0, 0.5)[2], 0.0);
    }
}
