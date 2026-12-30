//! Column-major transforms. OpenGL post-multiplies the current matrix.
use super::*;

pub(super) type Mat = [f32; 16];
pub(super) const ID: Mat = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

pub(super) fn transform(m: &Mat, v: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|i| m[i] * v[0] + m[i + 4] * v[1] + m[i + 8] * v[2] + m[i + 12] * v[3])
}
pub(super) fn multiply(a: &Mat, b: &Mat) -> Mat {
    std::array::from_fn(|i| (0..4).map(|k| a[(i & 3) + 4 * k] * b[(i & 12) + k]).sum())
}
pub(super) fn double(a: &[u32], i: usize) -> f32 {
    f64::from_bits(u64::from(a[i * 2]) | (u64::from(a[2 * i + 1]) << 32)) as f32
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: [f32; 3]) -> GlResult<[f32; 3]> {
    let n = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    if n == 0. {
        return Err(VALUE);
    }
    Ok(a.map(|x| x / n))
}

impl Context {
    pub(super) fn matrix(&mut self, mem: &Memory, n: &str, a: &[u32]) -> GlResult<()> {
        if n == "glMatrixMode" {
            if !matches!(a[0], 0x1700..=0x1702) {
                return Err(ENUM);
            }
            self.mode = a[0];
            return Ok(());
        }
        let idx = match self.mode {
            0x1700 => 0,
            0x1701 => 1,
            _ => 2 + self.active,
        };
        let stack = &mut self.stacks[idx];
        if n == "glPushMatrix" {
            if stack.len() == 32 {
                return Err(0x503);
            }
            stack.push(self.mat[idx]);
            return Ok(());
        }
        if n == "glPopMatrix" {
            self.mat[idx] = stack.pop().ok_or(0x504u32)?;
            return Ok(());
        }
        let f = |i| {
            if n.ends_with('f') {
                f32::from_bits(a[i])
            } else {
                double(a, i)
            }
        };
        let mut m = ID;
        match n {
            "glLoadIdentity" => {}
            "glLoadMatrixf" | "glLoadMatrixd" | "glMultMatrixf" | "glMultMatrixd" => {
                let ty = if n.ends_with('f') { FLOAT } else { DOUBLE };
                for (i, val) in m.iter_mut().enumerate() {
                    *val = scalar(mem, a[0], ty, i, false)?;
                }
            }
            "glTranslatef" | "glTranslated" => m[12..15].copy_from_slice(&[f(0), f(1), f(2)]),
            "glScalef" | "glScaled" => {
                m[0] = f(0);
                m[5] = f(1);
                m[10] = f(2);
            }
            "glRotatef" | "glRotated" => {
                let [x, y, z] = unit([f(1), f(2), f(3)])?;
                let (s, c) = f(0).to_radians().sin_cos();
                let t = 1. - c;
                m = [
                    x * x * t + c,
                    y * x * t + z * s,
                    z * x * t - y * s,
                    0.,
                    x * y * t - z * s,
                    y * y * t + c,
                    z * y * t + x * s,
                    0.,
                    x * z * t + y * s,
                    y * z * t - x * s,
                    z * z * t + c,
                    0.,
                    0.,
                    0.,
                    0.,
                    1.,
                ];
            }
            "glOrtho" | "gluOrtho2D" | "glFrustum" | "gluPerspective" => {
                let (l, r, b, t, z, far) = if n == "gluPerspective" {
                    let h = (f(0) * 0.5).to_radians().tan() * f(2);
                    let w = h * f(1);
                    (-w, w, -h, h, f(2), f(3))
                } else if n == "gluOrtho2D" {
                    (f(0), f(1), f(2), f(3), -1., 1.)
                } else {
                    (f(0), f(1), f(2), f(3), f(4), f(5))
                };
                if l == r || b == t || z == far {
                    return Err(VALUE);
                }
                let (x, y, d) = (1. / (r - l), 1. / (t - b), 1. / (far - z));
                if n == "glOrtho" || n == "gluOrtho2D" {
                    m[0] = 2. * x;
                    m[5] = 2. * y;
                    m[10] = -2. * d;
                    m[12] = -(r + l) * x;
                    m[13] = -(t + b) * y;
                    m[14] = -(far + z) * d;
                } else {
                    if z <= 0. || far <= 0. {
                        return Err(VALUE);
                    }
                    m[0] = 2. * z * x;
                    m[5] = 2. * z * y;
                    m[8] = (r + l) * x;
                    m[9] = (t + b) * y;
                    m[10] = -(far + z) * d;
                    m[11] = -1.;
                    m[14] = -2. * far * z * d;
                    m[15] = 0.;
                }
            }
            "gluLookAt" => {
                let v = unit([f(3) - f(0), f(4) - f(1), f(5) - f(2)])?;
                let x = unit(cross(v, [f(6), f(7), f(8)]))?;
                let y = cross(x, v);
                for i in 0..3 {
                    m[4 * i] = x[i];
                    m[4 * i + 1] = y[i];
                    m[4 * i + 2] = -v[i]
                }
                let mut t = ID;
                t[12..15].copy_from_slice(&[-f(0), -f(1), -f(2)]);
                m = multiply(&m, &t);
            }
            _ => return Err(OP),
        }
        self.mat[idx] = if n.starts_with("glLoad") {
            m
        } else {
            multiply(&self.mat[idx], &m)
        };
        Ok(())
    }
}
