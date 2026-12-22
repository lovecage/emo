//! The guy in the middle of the rings (docs/window.md, *The guy*): a fringe over one eye and
//! headphones. His face lies on the front of a ball, so his head tilts and turns as a head does,
//! from the neck.

use std::f32::consts::PI;

use windows_numerics::Matrix3x2;

use super::colors::Colors;
use super::paint::{mix, Color, Paint, Painter, Rect, WHITE};
use super::stage::at_rest;
use crate::sound::spectrum::HEIGHTS;

/// The drawing's own units: he's drawn in a square `BOX` wide, his head `HEAD` in radius.
const BOX: f32 = 1024.0;
const HEAD: f32 = 262.0;
/// How far under the middle of his head he turns, in head radii.
const NECK: f32 = 1.3;
/// The headband's radius in head radii, and its width.
const BAND: f32 = 1.0 + 58.0 / HEAD;
const BAND_WIDTH: f32 = 46.0;
/// Steps along each curve.
const STEPS: usize = 16;

/// How he holds his head: the tilt forward, the turn to a side and the lean, in radians; the tilt
/// his loose hair has reached; how open his eye is, 0 to 1.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Pose {
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
    pub hair: f32,
    pub eye: f32,
}

type Point = (f32, f32);

/// The points along Bézier curves from `start`, three points to a curve.
fn curve(start: Point, parts: &[[Point; 3]]) -> Vec<Point> {
    let mut points = vec![start];
    for [a, b, end] in parts {
        let from = *points.last().unwrap();
        points.extend((1..=STEPS).map(|i| {
            let t = i as f32 / STEPS as f32;
            let u = 1.0 - t;
            let k = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            let at = |from: f32, a: f32, b: f32, end: f32| k[0] * from + k[1] * a + k[2] * b + k[3] * end;
            (at(from.0, a.0, b.0, end.0), at(from.1, a.1, b.1, end.1))
        }));
    }
    points
}

/// Draws him `size` wide around `x`, `y`, in the gradient `one` to `two`, his hair in `hair`.
pub fn draw(painter: &Painter, (x, y): Point, size: f32, pose: Pose, (one, two): (Color, Color), hair: Color) {
    let unit = size / BOX;
    // The neck bends about half as far as the head, and brings the head forward and down.
    let neck = pose.pitch * 0.55;
    let down = NECK * (1.0 - neck.cos()) + 0.22 * neck.sin();
    let near = 1.0 + 0.17 * neck.sin();
    painter.place(
        Matrix3x2::scale(near, near)
            * Matrix3x2::translation(0.0, (down - NECK) * HEAD)
            * Matrix3x2::rotation(pose.roll)
            * Matrix3x2::translation(0.0, NECK * HEAD)
            * Matrix3x2::scale(unit, unit)
            * Matrix3x2::translation(x, y - 0.008 * size),
    );
    // A point in space, in head radii, turned with the head.
    let turn = |(x, y, z): (f32, f32, f32), pitch: f32| -> Point {
        let (s, c) = pitch.sin_cos();
        let (y, z) = (y * c + z * s, z * c - y * s);
        let (s, c) = pose.yaw.sin_cos();
        ((x * c + z * s) * HEAD, y * HEAD)
    };
    // A point of the flat drawing, on the front of the ball.
    let on_ball = |p: Point, ball: f32, pitch: f32| {
        let z = (ball * ball - p.0 * p.0 - p.1 * p.1).max(0.0).sqrt();
        turn((p.0, p.1, z), pitch)
    };
    // The eye and the mouth sit on a flatter front, so they keep their shape as he tilts.
    let on_face = |p: Point, share: f32| {
        let z = 0.45 + 0.5 * (1.0 - p.0 * p.0 - p.1 * p.1).max(0.0).sqrt();
        turn((p.0, p.1, z), pose.pitch * share)
    };
    let hair = Paint::Solid(hair);
    let phones = Paint::Solid(mix(one, two, 0.2));
    let band = || {
        let points: Vec<Point> = (0..=48)
            .map(|i| {
                let t = PI + i as f32 / 48.0 * PI;
                turn((BAND * t.cos(), BAND * t.sin(), 0.0), pose.pitch)
            })
            .collect();
        // Where it crosses the hair, a thin gap keeps the two apart.
        if pose.pitch > 0.0 {
            painter.stroke(&points, false, hair, BAND_WIDTH + 90.0 * pose.pitch.sin().min(0.25));
        }
        painter.stroke(&points, false, phones, BAND_WIDTH);
    };

    if pose.pitch <= 0.0 {
        band();
    }
    painter.circle(0.0, 0.0, HEAD, Paint::Corner(mix(one, WHITE, 0.35), two));

    // His hairline tilts with the head. The loose fringe, the second curve and the third, follows a
    // moment later and hangs a little further: it keeps its shape and goes down with its roots.
    let line = curve(
        (1.02, 0.02),
        &[
            [(0.86, -0.30), (0.66, -0.50), (0.42, -0.60)],
            [(0.34, -0.08), (-0.10, 0.44), (-0.72, 0.62)],
            [(-0.62, 0.48), (-0.58, 0.38), (-0.56, 0.26)],
            [(-0.72, 0.42), (-0.88, 0.42), (-1.03, 0.30)],
        ],
    );
    let root = on_ball((0.42, -0.60), 1.05, pose.hair);
    let mut edge: Vec<Point> = line
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let loose = if (STEPS..=4 * STEPS).contains(&i) {
                ((p.1 + 0.6) / 1.2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let held = on_ball(*p, 1.05, pose.pitch);
            let hung = (
                (p.0 + 0.10 * pose.hair.sin()) * HEAD,
                p.1 * HEAD + 0.62 * (root.1 + 0.60 * HEAD),
            );
            (held.0 + (hung.0 - held.0) * loose, held.1 + (hung.1 - held.1) * loose)
        })
        .collect();
    let over = curve(
        (-1.03, 0.30),
        &[
            [(-1.20, -0.60), (-0.55, -1.12), (0.05, -1.10)],
            [(0.62, -1.08), (1.10, -0.62), (1.02, 0.02)],
        ],
    );
    edge.extend(over.iter().map(|p| (p.0 * HEAD, p.1 * HEAD)));
    painter.polygon(&edge, hair);
    painter.stroke(&edge, true, Paint::Solid([two[0], two[1], two[2], 0.55]), 7.0);

    if pose.eye < 0.2 {
        let lid = curve((0.34, 0.14), &[[(0.42, 0.27), (0.62, 0.27), (0.70, 0.14)]]);
        let lid: Vec<Point> = lid.iter().map(|p| on_face(*p, 1.0)).collect();
        painter.stroke(&lid, false, hair, 26.0);
    } else {
        let (x, y) = on_face((0.52, 0.16), 1.0);
        let open = 36.0 * pose.eye;
        painter.fill(Rect::new(x - 36.0, y - open, 72.0, 2.0 * open), 36.0, hair);
    }
    let mouth = curve((0.06, 0.60), &[[(0.14, 0.55), (0.26, 0.55), (0.34, 0.60)]]);
    let mouth: Vec<Point> = mouth.iter().map(|p| on_face(*p, 0.66)).collect();
    painter.stroke(&mouth, false, hair, 22.0);

    if pose.pitch > 0.0 {
        band();
    }
    for side in [-1.0f32, 1.0] {
        let (x, _) = turn((side * BAND, 0.0, 0.0), pose.pitch);
        let height = 238.0 * (0.25 + 0.75 * pose.pitch.cos());
        painter.fill(Rect::new(x - 52.0, -height * 0.42, 104.0, height), 48.0, phones);
    }
    painter.place(Matrix3x2::identity());
}

/// The still rings, by `stage.hlsl`'s numbers: how many, the first one's radius, the step and the
/// swell, and the points around each.
const RINGS: usize = 12;
const FIRST: f32 = 74.0;
const STEP: f32 = 8.2;
const SWELL: f32 = 34.0;
const AROUND: usize = 2 * HEIGHTS;
/// Him in the rings' units.
const SIZE: f32 = 192.0;

/// Him in the middle of his rings at rest, for the installer: `unit` is one unit of their drawing.
pub fn still(painter: &Painter, (x, y): Point, unit: f32, colors: &Colors) {
    // A disc in the ground's colour under each, so the outer rings pass behind the inner ones.
    for ring in (0..RINGS).rev() {
        let fade = 1.0 - ring as f32 / RINGS as f32;
        let points: Vec<Point> = (0..AROUND)
            .map(|i| {
                let turn = i as f32 / AROUND as f32;
                let height = at_rest(true, ring, (i / 2 + HEIGHTS / 2) % HEIGHTS);
                let next = at_rest(true, ring, (i / 2 + 1 + HEIGHTS / 2) % HEIGHTS);
                let height = if i % 2 == 0 { height } else { (height + next) / 2.0 };
                let radius = (FIRST + STEP * ring as f32 + SWELL * height * height) * unit;
                let angle = PI / 2.0 - turn * 2.0 * PI;
                (x + radius * angle.cos(), y + radius * angle.sin())
            })
            .collect();
        let ink = mix(
            mix(colors.one, WHITE, 0.35),
            colors.two,
            1.4 * ring as f32 / RINGS as f32,
        );
        painter.polygon(&points, Paint::Solid(colors.background));
        let paint = Paint::Solid(mix(colors.background, ink, fade));
        painter.stroke(&points, true, paint, (0.8 + fade) * unit);
    }
    let pose = Pose {
        eye: 1.0,
        ..Pose::default()
    };
    draw(
        painter,
        (x, y),
        SIZE * unit,
        pose,
        (colors.one, colors.two),
        colors.hair,
    );
}
