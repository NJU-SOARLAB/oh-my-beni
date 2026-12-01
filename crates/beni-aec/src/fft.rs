pub(crate) use realfft::num_complex::Complex32 as C;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::Arc;

/// Inverses are normalized here. Both plans reuse the same scratch space.
pub(crate) struct Fft {
    f: Arc<dyn RealToComplex<f32>>,
    i: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<C>,
}
impl Fft {
    pub fn new(n: usize) -> Self {
        let mut planner = RealFftPlanner::new();
        let f = planner.plan_fft_forward(n);
        let i = planner.plan_fft_inverse(n);
        let scratch = vec![C::default(); f.get_scratch_len().max(i.get_scratch_len())];
        Self { f, i, scratch }
    }
    pub fn forward(&mut self, t: &mut [f32], f: &mut [C]) {
        self.f
            .process_with_scratch(t, f, &mut self.scratch)
            .unwrap();
    }
    pub fn inverse(&mut self, f: &mut [C], t: &mut [f32]) {
        f[0].im = 0.;
        f.last_mut().unwrap().im = 0.;
        self.i
            .process_with_scratch(f, t, &mut self.scratch)
            .unwrap();
        let scale = 1. / t.len() as f32;
        t.iter_mut().for_each(|v| *v *= scale);
    }
}
