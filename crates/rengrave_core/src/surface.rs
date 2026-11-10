// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Simeon H.K. Fitch

//! Surfacing: facing a rectangle of stock flat with a surfacing bit or end mill.
//!
//! The area is a rectangle of [`Settings::surface_width`] by [`Settings::surface_height`], placed
//! by the settings' origin like any other design. [`SurfacePath::calculate`] sweeps the center of
//! the bit over the area in the chosen [`SurfacePattern`], at one or more depths.
//!
//! Climb and conventional milling assume a clockwise spindle (`M3`), seen from above.

use crate::design::Design;
use crate::error::{Error, Result};
use crate::gcode::GcodeProgram;
use crate::geom::{Bounds, Point, Segment};
use crate::settings::{Origin, Settings, SurfacePattern};

/// The tool center's path over an area, repeated at each depth.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfacePath {
    /// The area that is surfaced.
    pub area: Bounds,
    /// The tool center's moves at one depth, in cutting order. The bit lifts clear between
    /// strokes; a stroke is a single polyline.
    pub strokes: Vec<Vec<Point>>,
    /// The Z of each pass over the strokes, shallowest first. The last is the final depth.
    pub depths: Vec<f64>,
}

impl Design {
    /// The outline of the area that [`InputType::Surface`](crate::InputType::Surface) surfaces,
    /// placed by `settings.origin`, `settings.x_origin` and `settings.y_origin`.
    pub(crate) fn surface_area(settings: &Settings) -> Self {
        let (w, h) = (settings.surface_width, settings.surface_height);
        let (mid_x, mid_y) = (w / 2.0, h / 2.0);
        let (x_zero, y_zero) = match settings.origin {
            Origin::TopLeft => (0.0, h),
            Origin::TopCenter => (mid_x, h),
            Origin::TopRight => (w, h),
            Origin::MidLeft => (0.0, mid_y),
            Origin::MidCenter | Origin::ArcCenter => (mid_x, mid_y),
            Origin::MidRight => (w, mid_y),
            Origin::BotCenter => (mid_x, 0.0),
            Origin::BotRight => (w, 0.0),
            Origin::BotLeft | Origin::Default => (0.0, 0.0),
        };
        let bounds = Bounds {
            min_x: settings.x_origin - x_zero,
            min_y: settings.y_origin - y_zero,
            max_x: settings.x_origin - x_zero + w,
            max_y: settings.y_origin - y_zero + h,
        };
        let corners = [
            (bounds.min_x, bounds.min_y),
            (bounds.max_x, bounds.min_y),
            (bounds.max_x, bounds.max_y),
            (bounds.min_x, bounds.max_y),
        ];
        let segments = (0..4)
            .map(|i| {
                let (x1, y1) = corners[i];
                let (x2, y2) = corners[(i + 1) % 4];
                Segment::new(x1, y1, x2, y2, 0, 1)
            })
            .collect();
        Self {
            segments,
            bounds,
            circle_radius: 0.0,
            circle_center: Point::default(),
            missing_chars: Vec::new(),
        }
    }
}

impl SurfacePath {
    /// Calculates the paths that surface `design`'s area, which comes from
    /// [`Job::layout`](crate::Job::layout) for a surfacing job.
    pub fn calculate(design: &Design, settings: &Settings) -> Result<Self> {
        settings.ensure_valid()?;
        if design.bounds.is_empty() {
            return Err(Error::NothingToCut("The area to surface is empty".into()));
        }
        let area = design.bounds;
        let over = settings.surface_overshoot;
        let centers = Bounds {
            min_x: area.min_x - over,
            min_y: area.min_y - over,
            max_x: area.max_x + over,
            max_y: area.max_y + over,
        };
        let radius = settings.surface_dia / 2.0;
        let step = settings.surface_dia * settings.surface_step / 100.0;
        let strokes = match settings.surface_pattern {
            SurfacePattern::ZigZag => vec![Self::raster(&centers, radius, step, settings, true)],
            SurfacePattern::OneWay => Self::raster(&centers, radius, step, settings, false)
                .chunks(2)
                .map(<[Point]>::to_vec)
                .collect(),
            SurfacePattern::Spiral => vec![Self::spiral(&centers, step, settings.surface_climb)],
        };
        Ok(Self {
            area,
            strokes,
            depths: Self::depths(settings),
        })
    }

    /// The Z of each pass: evenly spaced, no deeper than `surface_max_cut` apart, with the last
    /// pass at the final depth. A finish allowance adds one pass after the roughing passes.
    fn depths(settings: &Settings) -> Vec<f64> {
        let total = -settings.z_cut;
        let rough = total - settings.surface_finish;
        let mut depths = Vec::new();
        let passes = (rough / -settings.surface_max_cut - 1e-9).ceil().max(1.0) as usize;
        for pass in 1..=passes {
            depths.push(-(rough * pass as f64 / passes as f64));
        }
        if settings.surface_finish > 0.0 {
            depths.push(settings.z_cut);
        } else if let Some(last) = depths.last_mut() {
            *last = settings.z_cut;
        }
        depths
    }

    /// Positions of parallel lines from `lo` to `hi`, no further apart than `step`, such that a
    /// bit of `radius` centered on them covers everything between `lo + over` and `hi - over`.
    fn lines(lo: f64, hi: f64, radius: f64, step: f64) -> Vec<f64> {
        let span = hi - lo;
        if span / 2.0 <= radius {
            // A single pass down the middle reaches everything.
            return vec![lo + span / 2.0];
        }
        let n = (span / step - 1e-9).ceil().max(1.0) as usize;
        (0..=n).map(|i| lo + span * i as f64 / n as f64).collect()
    }

    /// Parallel strokes over `centers`. With `joined` they link into one back-and-forth
    /// polyline; otherwise the result holds the two ends of each stroke in turn.
    fn raster(
        centers: &Bounds,
        radius: f64,
        step: f64,
        settings: &Settings,
        joined: bool,
    ) -> Vec<Point> {
        let along_y = settings.surface_along_y;
        let (lo, hi, cross_lo, cross_hi) = if along_y {
            (centers.min_y, centers.max_y, centers.min_x, centers.max_x)
        } else {
            (centers.min_x, centers.max_x, centers.min_y, centers.max_y)
        };
        // The cross position advances in the positive direction. The material then lies on the
        // left of a stroke along +X and on the right of a stroke along +Y.
        let forward = settings.surface_climb != along_y;
        let mut points = Vec::new();
        for (i, cross) in Self::lines(cross_lo, cross_hi, radius, step)
            .into_iter()
            .enumerate()
        {
            let outbound = if joined {
                forward == (i % 2 == 0)
            } else {
                forward
            };
            let (from, to) = if outbound { (lo, hi) } else { (hi, lo) };
            for along in [from, to] {
                points.push(if along_y {
                    Point::new(cross, along)
                } else {
                    Point::new(along, cross)
                });
            }
        }
        points
    }

    /// Concentric rectangles from the outside in, ending on the centerline.
    fn spiral(centers: &Bounds, step: f64, climb: bool) -> Vec<Point> {
        let half = centers.width().min(centers.height()) / 2.0;
        let rings = (half / step - 1e-9).ceil().max(1.0) as usize;
        let mut points = Vec::new();
        for ring in 0..rings {
            let inset = half * ring as f64 / rings as f64;
            let (x0, y0) = (centers.min_x + inset, centers.min_y + inset);
            let (x1, y1) = (centers.max_x - inset, centers.max_y - inset);
            let corners = if climb {
                [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)]
            } else {
                [(x0, y0), (x0, y1), (x1, y1), (x1, y0), (x0, y0)]
            };
            points.extend(corners.map(|(x, y)| Point::new(x, y)));
        }
        let start = Point::new(centers.min_x + half, centers.min_y + half);
        let end = Point::new(centers.max_x - half, centers.max_y - half);
        points.push(start);
        if start.distance(end) > 0.0 {
            points.push(end);
        }
        points
    }
}

impl GcodeProgram {
    /// Generates the program that surfaces the area of `path`.
    pub fn generate_surface(path: &SurfacePath, settings: &Settings) -> Result<Vec<String>> {
        settings.ensure_valid()?;
        if path.strokes.is_empty() || path.depths.is_empty() {
            return Err(Error::NothingToCut("There is nothing to surface".into()));
        }
        let mut out = if settings.no_comments {
            Vec::new()
        } else {
            Self::settings_block(settings)
        };
        let dp = settings.units.coord_decimals();
        let dp_feed = settings.units.feed_decimals();
        let safe = if settings.disable_variables {
            format!("{:.dp$}", settings.z_safe)
        } else {
            out.push(format!("#1 = {:.dp$}  ( Safe Z )", settings.z_safe));
            "#1".to_string()
        };
        Self::preamble(settings, &mut out);

        let feed = format!("{:.dp_feed$}", settings.feed);
        let plunge = format!("{:.dp_feed$}", settings.plunge);
        let plunge_differs = plunge != format!("{:.dp_feed$}", 0.0) && plunge != feed;
        out.push(format!("F{feed}"));

        for (pass, &z) in path.depths.iter().enumerate() {
            if !settings.no_comments {
                out.push(format!("( Pass {} at Z{z:.dp$} )", pass + 1));
            }
            for stroke in &path.strokes {
                let Some((first, rest)) = stroke.split_first() else {
                    continue;
                };
                out.push(format!("G0 Z{safe}"));
                out.push(format!("G0 X{:.dp$} Y{:.dp$}", first.x, first.y));
                out.push(if plunge_differs {
                    format!("G1 Z{z:.dp$} F{plunge}")
                } else {
                    format!("G1 Z{z:.dp$}")
                });
                for (i, p) in rest.iter().enumerate() {
                    let feed_word = if i == 0 && plunge_differs {
                        format!(" F{feed}")
                    } else {
                        String::new()
                    };
                    out.push(format!("G1 X{:.dp$} Y{:.dp$}{feed_word}", p.x, p.y));
                }
            }
        }
        out.push(format!("G0 Z{safe}"));
        Self::split_lines(&settings.g_post, &mut out);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::InputType;
    use approx::assert_abs_diff_eq;

    fn settings() -> Settings {
        Settings {
            input_type: InputType::Surface,
            surface_width: 4.0,
            surface_height: 3.0,
            surface_dia: 1.0,
            surface_step: 50.0,
            surface_overshoot: 0.5,
            z_cut: -0.05,
            surface_max_cut: -0.02,
            ..Settings::default()
        }
    }

    fn path(settings: &Settings) -> SurfacePath {
        SurfacePath::calculate(&Design::surface_area(settings), settings).unwrap()
    }

    /// The Y of every stroke end, in order, of a path along X.
    fn rows(path: &SurfacePath) -> Vec<f64> {
        path.strokes.iter().flatten().map(|p| p.y).collect()
    }

    #[test]
    fn default_settings_are_valid_for_surfacing() {
        assert!(settings().validate().is_empty());
    }

    #[test]
    fn invalid_surface_settings_are_reported() {
        let issues = Settings {
            surface_width: 0.0,
            surface_step: 150.0,
            surface_finish: 0.1,
            ..settings()
        }
        .validate();
        let fields: Vec<_> = issues.iter().map(|i| i.field).collect();
        assert_eq!(fields, ["surface_width", "surface_step", "surface_finish"]);
    }

    #[test]
    fn origin_places_the_area() {
        let design = Design::surface_area(&Settings {
            origin: Origin::MidCenter,
            ..settings()
        });
        assert_abs_diff_eq!(design.bounds.min_x, -2.0);
        assert_abs_diff_eq!(design.bounds.max_y, 1.5);
        assert_eq!(design.segments.len(), 4);
    }

    #[test]
    fn zig_zag_alternates_and_covers_the_area() {
        let s = settings();
        let p = path(&s);
        assert_eq!(p.strokes.len(), 1);
        let points = &p.strokes[0];
        // Centers run from -0.5 to 3.5 in Y: 8 steps of 0.5.
        assert_eq!(points.len(), 2 * 9);
        assert_abs_diff_eq!(points[0].x, -0.5);
        assert_abs_diff_eq!(points[1].x, 4.5);
        assert_abs_diff_eq!(points[2].x, 4.5);
        assert_abs_diff_eq!(points[3].x, -0.5);
        let ys = rows(&p);
        assert_abs_diff_eq!(ys[0], -0.5);
        assert_abs_diff_eq!(*ys.last().unwrap(), 3.5);
        for pair in ys.chunks(2).collect::<Vec<_>>().windows(2) {
            assert!(pair[1][0] - pair[0][0] <= 0.5 + 1e-9);
        }
    }

    #[test]
    fn one_way_strokes_all_run_the_same_direction() {
        let s = Settings {
            surface_pattern: SurfacePattern::OneWay,
            ..settings()
        };
        let p = path(&s);
        assert_eq!(p.strokes.len(), 9);
        for stroke in &p.strokes {
            assert_eq!(stroke.len(), 2);
            assert!(stroke[0].x < stroke[1].x, "climb along X runs toward +X");
        }
        let conventional = path(&Settings {
            surface_climb: false,
            ..s
        });
        assert!(conventional.strokes[0][0].x > conventional.strokes[0][1].x);
    }

    #[test]
    fn along_y_swaps_the_axes_and_climb_direction() {
        let s = Settings {
            surface_pattern: SurfacePattern::OneWay,
            surface_along_y: true,
            ..settings()
        };
        let p = path(&s);
        // Centers run from -0.5 to 4.5 in X: 10 steps of 0.5.
        assert_eq!(p.strokes.len(), 11);
        assert!(
            p.strokes[0][0].y > p.strokes[0][1].y,
            "climb along Y runs toward -Y"
        );
        assert_abs_diff_eq!(p.strokes[0][0].x, -0.5);
    }

    #[test]
    fn a_wide_bit_makes_one_pass() {
        let s = Settings {
            surface_height: 1.5,
            surface_dia: 2.0,
            surface_overshoot: 0.0,
            ..settings()
        };
        let p = path(&s);
        assert_eq!(rows(&p), [0.75, 0.75]);
    }

    #[test]
    fn spiral_narrows_to_the_centerline() {
        let p = path(&Settings {
            surface_pattern: SurfacePattern::Spiral,
            ..settings()
        });
        let points = &p.strokes[0];
        // The center rectangle is 5 by 4; rings step in 2 / 4 = 0.5 at a time.
        assert_eq!(
            &points[..5],
            &[
                Point::new(-0.5, -0.5),
                Point::new(4.5, -0.5),
                Point::new(4.5, 3.5),
                Point::new(-0.5, 3.5),
                Point::new(-0.5, -0.5),
            ]
        );
        let last = points[points.len() - 1];
        assert_abs_diff_eq!(last.y, 1.5);
        assert_abs_diff_eq!(last.x, 2.5);
        assert_abs_diff_eq!(points[points.len() - 2].x, 1.5);
        let conventional = path(&Settings {
            surface_pattern: SurfacePattern::Spiral,
            surface_climb: false,
            ..settings()
        });
        assert_eq!(conventional.strokes[0][1], Point::new(-0.5, 3.5));
    }

    #[test]
    fn depths_respect_the_pass_limit_and_end_at_the_final_depth() {
        let depths = SurfacePath::depths(&settings());
        assert_eq!(depths.len(), 3);
        assert!(depths.windows(2).all(|w| w[0] - w[1] <= 0.02 + 1e-9));
        assert_abs_diff_eq!(*depths.last().unwrap(), -0.05);
    }

    #[test]
    fn a_finish_allowance_adds_a_final_pass() {
        let depths = SurfacePath::depths(&Settings {
            surface_finish: 0.01,
            ..settings()
        });
        assert_eq!(depths.len(), 3);
        assert_abs_diff_eq!(depths[1], -0.04);
        assert_abs_diff_eq!(depths[2], -0.05);
        let shallow = SurfacePath::depths(&Settings {
            z_cut: -0.01,
            ..settings()
        });
        assert_eq!(shallow, [-0.01]);
    }

    #[test]
    fn program_retracts_and_plunges_for_each_stroke_and_depth() {
        let s = Settings {
            surface_pattern: SurfacePattern::OneWay,
            plunge: 2.0,
            ..settings()
        };
        let program = GcodeProgram::generate_surface(&path(&s), &s).unwrap();
        let count = |prefix: &str| program.iter().filter(|l| l.starts_with(prefix)).count();
        assert_eq!(count("G1 Z"), 9 * 3);
        assert_eq!(count("G0 X"), 9 * 3);
        assert!(program.iter().any(|l| l.starts_with("G1 Z-0.0167 F2.00")));
        assert!(
            program
                .iter()
                .any(|l| l.starts_with("G1 X4.5000 Y-0.5000 F5.00"))
        );
        assert_eq!(program.last().map(String::as_str), Some("M2"));
    }

    #[test]
    fn simulation_removes_the_whole_area_to_the_final_depth() {
        use crate::simulate::Simulation;
        for pattern in SurfacePattern::ALL {
            let s = Settings {
                surface_pattern: *pattern,
                units: crate::settings::Units::Millimeters,
                surface_width: 30.0,
                surface_height: 20.0,
                surface_dia: 8.0,
                surface_step: 75.0,
                surface_overshoot: 4.0,
                z_safe: 5.0,
                z_cut: -1.0,
                surface_max_cut: -0.5,
                feed: 1000.0,
                ..settings()
            };
            let design = Design::surface_area(&s);
            let lines = GcodeProgram::generate_surface(&path(&s), &s).unwrap();
            let mut sim =
                Simulation::new(&lines, &design, &s, Simulation::DEFAULT_RESOLUTION).unwrap();
            sim.run_to_end();
            // Every point of the area, sampled across it, is at the final depth.
            for i in 0..=10 {
                for j in 0..=10 {
                    let x = design.bounds.min_x + 30.0 * f64::from(i) / 10.0;
                    let y = design.bounds.min_y + 20.0 * f64::from(j) / 10.0;
                    let z = f64::from(sim.height_at(x, y).unwrap());
                    assert_abs_diff_eq!(z, -1.0, epsilon = 0.01);
                }
            }
        }
    }

    #[test]
    fn settings_survive_a_round_trip() {
        let original = Settings {
            surface_pattern: SurfacePattern::Spiral,
            surface_along_y: true,
            surface_climb: false,
            surface_finish: 0.01,
            ..settings()
        };
        let mut restored = Settings::default();
        let problems = restored.apply_settings_text(&original.to_settings_lines().join("\n"));
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(restored, original);
    }

    #[test]
    fn nothing_is_written_for_invalid_settings() {
        let s = Settings {
            z_cut: 0.1,
            ..settings()
        };
        assert!(SurfacePath::calculate(&Design::surface_area(&s), &s).is_err());
    }
}
