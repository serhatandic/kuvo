//! Where a bot up close looks while something goes on around it, over what its state has it do.

use super::motion::Pose;

/// How soon its eyes are there.
const SOON: f32 = 13.;

/// Stepped with the bot's motion, as time passes.
#[derive(Clone, Debug, Default)]
pub struct Gaze {
    now: [f32; 2],
    to: Option<[f32; 2]>,
    weight: f32,
}

impl Gaze {
    /// From where it stands at a place, both in points; `None`: as its state looks.
    pub fn at(&mut self, look: Option<([f32; 2], [f32; 2])>) {
        self.to = look.map(|(from, at)| {
            let (dx, dy) = (at[0] - from[0], at[1] - from[1]);
            let away = dx.hypot(dy).max(1.);
            let far = (away / 160.).min(1.);
            [dx / away * 0.36 * far, dy / away * 0.3 * far]
        });
    }

    /// This way, in radii of its body. The first it's given is where it looks at once.
    pub fn along(&mut self, way: [f32; 2]) {
        self.to = Some(way);
        if self.weight < 0.01 {
            (self.now, self.weight) = (way, 1.);
        }
    }

    pub fn step(&mut self, dt: f32) {
        let k = 1. - (-dt * SOON).exp();
        self.weight += (self.heads_for() - self.weight) * k;
        if let Some(to) = self.to {
            for (now, to) in self.now.iter_mut().zip(to) {
                *now += (to - *now) * k;
            }
        }
        if self.rests() {
            self.settle();
        }
    }

    /// Where it goes, at once (Reduce Motion).
    pub fn settle(&mut self) {
        self.weight = self.heads_for();
        self.now = self.to.unwrap_or(self.now);
    }

    fn heads_for(&self) -> f32 {
        f32::from(u8::from(self.to.is_some()))
    }

    /// Whether its eyes are where they go.
    pub fn rests(&self) -> bool {
        let near = |a: f32, b: f32| (a - b).abs() < 0.002;
        near(self.weight, self.heads_for()) && self.to.is_none_or(|to| near(self.now[0], to[0]) && near(self.now[1], to[1]))
    }

    /// `pose`, looking there.
    pub fn over(&self, mut pose: Pose) -> Pose {
        let w = self.weight;
        let toward = |a: f32, b: f32| a + (b - a) * w;
        pose.gx = toward(pose.gx, self.now[0]);
        pose.gy = toward(pose.gy, self.now[1]);
        pose.gaze_angle = toward(pose.gaze_angle, 0.);
        pose.focused = pose.focused.max(w);
        pose
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_looks_there_and_back_and_comes_to_rest() {
        let mut gaze = Gaze::default();
        assert!(gaze.rests());
        gaze.at(Some(([100., 100.], [400., 100.])));
        assert!(!gaze.rests());
        let frames = (0..120).take_while(|_| { gaze.step(1. / 60.); !gaze.rests() }).count();
        assert!(frames < 60, "{frames} frames");
        let pose = gaze.over(Pose::rest());
        assert_eq!([pose.gx, pose.gy, pose.focused], [0.36, 0., 1.]);
        gaze.at(None);
        (0..120).for_each(|_| gaze.step(1. / 60.));
        assert!(gaze.rests());
        assert_eq!(gaze.over(Pose::rest()).gx, Pose::rest().gx);
    }
}
