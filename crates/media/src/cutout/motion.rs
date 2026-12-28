//! Masks for the frames the model did not see, moved there along the motion of the picture.

/// The side of the square pictures the model sees and of its masks.
pub const MASK_SIDE: usize = 512;

// Motion is found at half the side and below, down to this one.
const COARSEST_SIDE: usize = 32;
const PASSES_PER_LEVEL: usize = 3;
const MATCH_RADIUS: usize = 5;
const SMOOTH_RADIUS: usize = 4;
// Keeps flat areas, where any motion fits, from moving at random.
const FLAT_DAMPING: f32 = 1e-4;
// The guided filter pulls the edge of a mask to the edges of the picture.
const GUIDE_RADIUS: usize = 3;
const GUIDE_DAMPING: f32 = 1e-3;
const EDGE_RADIUS: usize = 4;

/// A square picture or mask of values 0 to 1.
#[derive(Clone)]
struct Plane {
    side: usize,
    values: Vec<f32>,
}

/// A frame as the motion search needs it: its brightness, then halved level by level.
pub struct Guide {
    full: Plane,
    levels: Vec<Plane>,
}

impl Guide {
    /// From `MASK_SIDE` squared brightness bytes.
    pub fn new(luma: &[u8]) -> Self {
        let full = Plane::from_bytes(luma);
        let mut levels = vec![full.halved()];
        while levels[levels.len() - 1].side > COARSEST_SIDE {
            levels.push(levels[levels.len() - 1].halved());
        }

        Self { full, levels }
    }
}

/// The mask of a frame the model did see, with its edge pulled to the picture.
pub fn refined(mask: &[u8], guide: &Guide) -> Vec<u8> {
    Plane::from_bytes(mask).refined(&guide.full).bytes()
}

/// The mask of a frame between two the model saw. `mix` is 0 at `before` and 1 at `after`.
pub fn between(
    guide: &Guide,
    before: (&Guide, &[u8]),
    after: (&Guide, &[u8]),
    mix: f32,
) -> Vec<u8> {
    let [mut mask, next] = [before, after].map(|(other, mask)| {
        let flow = Flow::find(guide, other);
        flow.warp(&Plane::from_bytes(mask))
    });
    for (value, next) in mask.values.iter_mut().zip(next.values) {
        *value += (next - *value) * mix;
    }

    mask.refined(&guide.full).bytes()
}

/// Where each point of one frame is in another, in pixels of the finest level.
struct Flow {
    across: Plane,
    down: Plane,
}

impl Flow {
    /// Lucas and Kanade, from the coarsest level to the finest.
    fn find(from: &Guide, to: &Guide) -> Self {
        let coarsest = from.levels[from.levels.len() - 1].side;
        let mut flow = Self {
            across: Plane::zero(coarsest),
            down: Plane::zero(coarsest),
        };
        for (from, to) in from.levels.iter().zip(&to.levels).rev() {
            if flow.across.side < from.side {
                flow.across = flow.across.doubled_motion();
                flow.down = flow.down.doubled_motion();
            }
            for _ in 0..PASSES_PER_LEVEL {
                flow.improve(from, to);
            }
        }

        flow
    }

    fn improve(&mut self, from: &Plane, to: &Plane) {
        let side = from.side;
        let moved = self.moved(to);
        let mut terms = [(); 5].map(|()| Plane::zero(side));
        for y in 0..side {
            for x in 0..side {
                let at = y * side + x;
                let slope_x = (moved.at(x + 1, y) - moved.at(x.saturating_sub(1), y)) * 0.5;
                let slope_y = (moved.at(x, y + 1) - moved.at(x, y.saturating_sub(1))) * 0.5;
                let change = moved.values[at] - from.values[at];
                let products = [
                    slope_x * slope_x,
                    slope_x * slope_y,
                    slope_y * slope_y,
                    slope_x * change,
                    slope_y * change,
                ];
                for (term, product) in terms.iter_mut().zip(products) {
                    term.values[at] = product;
                }
            }
        }
        let [xx, xy, yy, xt, yt] = terms.map(|term| term.averaged(MATCH_RADIUS));

        for at in 0..side * side {
            let (a, b, c) = (
                xx.values[at] + FLAT_DAMPING,
                xy.values[at],
                yy.values[at] + FLAT_DAMPING,
            );
            let determinant = a * c - b * b;
            let step_x = (b * yt.values[at] - c * xt.values[at]) / determinant;
            let step_y = (b * xt.values[at] - a * yt.values[at]) / determinant;
            self.across.values[at] += step_x.clamp(-1.0, 1.0);
            self.down.values[at] += step_y.clamp(-1.0, 1.0);
        }
        self.across = self.across.averaged(SMOOTH_RADIUS);
        self.down = self.down.averaged(SMOOTH_RADIUS);
    }

    /// `plane`, of the side of the flow, read where the flow points.
    fn moved(&self, plane: &Plane) -> Plane {
        let side = plane.side;
        let values = (0..side * side)
            .map(|at| {
                let x = (at % side) as f32 + self.across.values[at];
                let y = (at / side) as f32 + self.down.values[at];
                plane.sample(x, y)
            })
            .collect();

        Plane { side, values }
    }

    /// `mask`, twice the side of the flow, read where the flow points.
    fn warp(&self, mask: &Plane) -> Plane {
        let across = self.across.doubled_motion();
        let down = self.down.doubled_motion();

        Self { across, down }.moved(mask)
    }
}

impl Plane {
    fn zero(side: usize) -> Self {
        Self {
            side,
            values: vec![0.0; side * side],
        }
    }

    fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            side: MASK_SIDE,
            values: bytes.iter().map(|&byte| f32::from(byte) / 255.0).collect(),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        self.values
            .iter()
            .map(|&value| (value.clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect()
    }

    /// The nearest value inside the plane.
    fn at(&self, x: usize, y: usize) -> f32 {
        self.values[y.min(self.side - 1) * self.side + x.min(self.side - 1)]
    }

    fn sample(&self, x: f32, y: f32) -> f32 {
        let limit = (self.side - 1) as f32;
        let (x, y) = (x.clamp(0.0, limit), y.clamp(0.0, limit));
        let (left, top) = (x as usize, y as usize);
        let (right, bottom) = (x - left as f32, y - top as f32);
        let upper = self.at(left, top) * (1.0 - right) + self.at(left + 1, top) * right;
        let lower = self.at(left, top + 1) * (1.0 - right) + self.at(left + 1, top + 1) * right;

        upper * (1.0 - bottom) + lower * bottom
    }

    fn halved(&self) -> Self {
        let side = self.side / 2;
        let values = (0..side * side)
            .map(|at| {
                let (x, y) = (at % side * 2, at / side * 2);
                (self.at(x, y) + self.at(x + 1, y) + self.at(x, y + 1) + self.at(x + 1, y + 1))
                    / 4.0
            })
            .collect();

        Self { side, values }
    }

    /// Twice the side, and twice the distances it holds.
    fn doubled_motion(&self) -> Self {
        let side = self.side * 2;
        let values = (0..side * side)
            .map(|at| {
                let x = ((at % side) as f32 - 0.5) / 2.0;
                let y = ((at / side) as f32 - 0.5) / 2.0;
                self.sample(x, y) * 2.0
            })
            .collect();

        Self { side, values }
    }

    /// The mean of the square around each value, by running sums along rows and then columns.
    /// Past an edge of the plane the edge value counts again.
    fn averaged(&self, radius: usize) -> Self {
        let side = self.side;
        let last = side - 1;
        let share = 1.0 / (radius * 2 + 1) as f32;
        let mut rows = Self::zero(side);
        for (row, out) in self.values.chunks(side).zip(rows.values.chunks_mut(side)) {
            let mut sum: f32 = (0..=radius * 2)
                .map(|at| row[at.saturating_sub(radius).min(last)])
                .sum();
            for (x, out) in out.iter_mut().enumerate() {
                *out = sum * share;
                sum += row[(x + radius + 1).min(last)] - row[x.saturating_sub(radius)];
            }
        }

        // A whole row of sums moves down at once, which keeps the memory in order.
        let row = |y: usize| &rows.values[y.min(last) * side..][..side];
        let mut sums = vec![0.0; side];
        for at in 0..=radius * 2 {
            for (sum, value) in sums.iter_mut().zip(row(at.saturating_sub(radius))) {
                *sum += value;
            }
        }
        let mut columns = Self::zero(side);
        for (y, out) in columns.values.chunks_mut(side).enumerate() {
            let (coming, going) = (row(y + radius + 1), row(y.saturating_sub(radius)));
            for (((out, sum), coming), going) in
                out.iter_mut().zip(&mut sums).zip(coming).zip(going)
            {
                *out = *sum * share;
                *sum += coming - going;
            }
        }

        columns
    }

    /// The guided filter of He, Sun and Tang, applied near the edge of the mask only.
    fn refined(&self, guide: &Plane) -> Self {
        let product = |a: &Plane, b: &Plane| Plane {
            side: self.side,
            values: a.values.iter().zip(&b.values).map(|(a, b)| a * b).collect(),
        };
        let guide_mean = guide.averaged(GUIDE_RADIUS);
        let mask_mean = self.averaged(GUIDE_RADIUS);
        let both = product(guide, self).averaged(GUIDE_RADIUS);
        let squared = product(guide, guide).averaged(GUIDE_RADIUS);

        let mut slope = Self::zero(self.side);
        let mut offset = Self::zero(self.side);
        for at in 0..self.values.len() {
            let mean = guide_mean.values[at];
            let covariance = both.values[at] - mean * mask_mean.values[at];
            let variance = squared.values[at] - mean * mean;
            slope.values[at] = covariance / (variance + GUIDE_DAMPING);
            offset.values[at] = mask_mean.values[at] - slope.values[at] * mean;
        }
        let slope = slope.averaged(GUIDE_RADIUS);
        let offset = offset.averaged(GUIDE_RADIUS);

        let inside = Plane {
            side: self.side,
            values: self
                .values
                .iter()
                .map(|&value| f32::from(value > 0.5))
                .collect(),
        }
        .averaged(EDGE_RADIUS);
        let values = (0..self.values.len())
            .map(|at| {
                let is_edge = inside.values[at] > 0.001 && inside.values[at] < 0.999;
                if is_edge {
                    (slope.values[at] * guide.values[at] + offset.values[at]).clamp(0.0, 1.0)
                } else {
                    self.values[at]
                }
            })
            .collect();

        Self {
            side: self.side,
            values,
        }
    }
}
