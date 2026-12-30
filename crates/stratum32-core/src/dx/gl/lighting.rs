//! Fixed-function lighting is evaluated when the vertex is specified, so
//! material changes inside glBegin and transforms at list replay take effect.
use super::*;
type Color = [f32; 4];
type Vec3 = [f32; 3];
const BLACK: Color = [0., 0., 0., 1.];
const AMBIENT: Color = [0.2, 0.2, 0.2, 1.];

#[derive(Clone, Copy)]
struct Material {
    ambient: Color,
    diffuse: Color,
    specular: Color,
    emission: Color,
    shine: f32,
}
impl Material {
    fn set(&mut self, param: u32, c: Color) -> GlResult<()> {
        match param {
            0x1200 => self.ambient = c,
            0x1201 => self.diffuse = c,
            0x1202 => self.specular = c,
            0x1600 => self.emission = c,
            0x1601 if (0.0..=128.).contains(&c[0]) => self.shine = c[0],
            0x1601 => return Err(VALUE),
            0x1602 => {
                self.ambient = c;
                self.diffuse = c;
            }
            _ => return Err(ENUM),
        }
        Ok(())
    }
}
#[derive(Clone, Copy)]
struct Light {
    ambient: Color,
    diffuse: Color,
    specular: Color,
    position: Color,
    direction: Vec3,
    cutoff: f32,
    exponent: f32,
    attenuation: Vec3,
}
pub(super) struct Lighting {
    lights: [Light; 8],
    material: Material,
    ambient: Color,
    local: bool,
    track: u32,
}
impl Default for Lighting {
    fn default() -> Self {
        let mut lights = [Light {
            ambient: BLACK,
            diffuse: BLACK,
            specular: BLACK,
            position: [0., 0., 1., 0.],
            direction: [0., 0., -1.],
            cutoff: 180.,
            exponent: 0.,
            attenuation: [1., 0., 0.],
        }; 8];
        lights[0].diffuse = [1.; 4];
        lights[0].specular = [1.; 4];
        Self {
            lights,
            ambient: AMBIENT,
            local: false,
            track: 0x1602,
            material: Material {
                ambient: AMBIENT,
                diffuse: [0.8, 0.8, 0.8, 1.],
                specular: BLACK,
                emission: BLACK,
                shine: 0.,
            },
        }
    }
}
fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn unit(v: Vec3) -> Vec3 {
    let len = dot(v, v).sqrt();
    if len > 0. {
        v.map(|x| x / len)
    } else {
        [0.; 3]
    }
}
fn normal(m: &Mat, n: Vec3) -> Vec3 {
    // Columns of the cofactor matrix, divided by the determinant.
    let cross = |a: usize, b: usize| {
        [
            m[a + 1] * m[b + 2] - m[a + 2] * m[b + 1],
            m[a + 2] * m[b] - m[a] * m[b + 2],
            m[a] * m[b + 1] - m[a + 1] * m[b],
        ]
    };
    let (x, y, z) = (cross(4, 8), cross(8, 0), cross(0, 4));
    let det = dot([m[0], m[1], m[2]], x);
    if det == 0. {
        return [0.; 3];
    }
    std::array::from_fn(|i| (x[i] * n[0] + y[i] * n[1] + z[i] * n[2]) / det)
}

pub(super) fn handles(n: &str) -> bool {
    n.starts_with("glLight") || n.starts_with("glMaterial") || n == "glColorMaterial"
}
#[derive(Clone, Copy)]
pub(super) enum Setting {
    Model(u32, Color),
    Material(u32, Color),
    Track(u32),
    Source(usize, u32, Color),
}
pub(super) fn decode(mem: &Memory, n: &str, a: &[u32]) -> GlResult<Setting> {
    let model = n.starts_with("glLightModel");
    let key = a[usize::from(!model)];
    let material = n.starts_with("glMaterial") || n == "glColorMaterial";
    if material && !matches!(a[0], 0x404 | 0x408) {
        return Err(ENUM);
    }
    if n == "glColorMaterial" {
        if !matches!(key, 0x1200..=0x1202 | 0x1600 | 0x1602) {
            return Err(ENUM);
        }
        return Ok(Setting::Track(key));
    }
    let vector = n.ends_with('v');
    let float = n.trim_end_matches('v').ends_with('f');
    let count = match key {
        0x1200..=0x1203 | 0x1600 | 0x1602 | 0xb53 => 4,
        0x1204 => 3,
        _ => 1,
    };
    if count != 1 && !vector {
        return Err(ENUM);
    }
    let ptr = *a.last().ok_or(OP)?;
    let mut c = [0.; 4];
    for (i, x) in c.iter_mut().take(count).enumerate() {
        let normalize = count == 4 && key != 0x1203;
        *x = if vector {
            scalar(mem, ptr, if float { FLOAT } else { 0x1404 }, i, normalize)?
        } else if float {
            f32::from_bits(ptr)
        } else {
            ptr as i32 as f32
        };
    }
    Ok(if model {
        Setting::Model(key, c)
    } else if material {
        Setting::Material(key, c)
    } else {
        Setting::Source(a[0].wrapping_sub(0x4000) as usize, key, c)
    })
}

impl Context {
    pub(super) fn set_light(&mut self, setting: Setting) -> GlResult<()> {
        if self.primitive.is_some() && !matches!(setting, Setting::Material(..)) {
            return Err(OP);
        }
        let cfg = &mut self.lighting;
        match setting {
            Setting::Material(key, c) => cfg.material.set(key, c)?,
            Setting::Model(0xb53, c) => cfg.ambient = c,
            Setting::Model(0xb51, c) => cfg.local = c[0] != 0.,
            Setting::Model(0xb52, c) if c[0] == 0. => {}
            Setting::Model(..) => return Err(ENUM),
            Setting::Track(key) => cfg.track = key,
            Setting::Source(i, key, c) => {
                let l = cfg.lights.get_mut(i).ok_or(ENUM)?;
                match key {
                    0x1200 => l.ambient = c,
                    0x1201 => l.diffuse = c,
                    0x1202 => l.specular = c,
                    0x1203 => l.position = matrix::transform(&self.mat[0], c),
                    0x1204 => l.direction = unit(normal(&self.mat[0], [c[0], c[1], c[2]])),
                    0x1205 if (0.0..=128.).contains(&c[0]) => l.exponent = c[0],
                    0x1206 if c[0] == 180. || (0.0..=90.).contains(&c[0]) => l.cutoff = c[0],
                    0x1207..=0x1209 if c[0] >= 0. => l.attenuation[(key - 0x1207) as usize] = c[0],
                    0x1205..=0x1209 => return Err(VALUE),
                    _ => return Err(ENUM),
                }
            }
        }
        Ok(())
    }
    pub(super) fn shade(&self, pos: Color, n: Vec3, color: Color) -> Color {
        let cfg = &self.lighting;
        let mut mat = cfg.material;
        if self.is_enabled(0xb57) {
            let _ = mat.set(cfg.track, color);
        }
        let mut n = normal(&self.mat[0], n);
        if self.is_enabled(0xba1) {
            n = unit(n)
        }
        let eye = matrix::transform(&self.mat[0], pos);
        let p: Vec3 = std::array::from_fn(|k| {
            if eye[3] != 0. {
                eye[k] / eye[3]
            } else {
                eye[k]
            }
        });
        let view = if cfg.local {
            unit(p.map(|x| -x))
        } else {
            [0., 0., 1.]
        };
        let mut c: Color =
            std::array::from_fn(|k| mat.emission[k] + cfg.ambient[k] * mat.ambient[k]);
        for (i, l) in cfg.lights.iter().enumerate() {
            if !self.is_enabled(0x4000 + i as u32) {
                continue;
            }
            let w = l.position[3];
            let delta = std::array::from_fn(|k| {
                if w == 0. {
                    l.position[k]
                } else {
                    l.position[k] / w - p[k]
                }
            });
            let v = unit(delta);
            let mut gain = 1.;
            if w != 0. {
                let distance = dot(delta, delta).sqrt();
                let denom = dot(l.attenuation, [1., distance, distance * distance]);
                if denom <= 0. {
                    continue;
                }
                gain /= denom;
            }
            if l.cutoff != 180. {
                let d = -dot(v, l.direction);
                if d < l.cutoff.to_radians().cos() {
                    continue;
                }
                gain *= d.max(0.).powf(l.exponent);
            }
            let diffuse = dot(v, n).max(0.);
            let spec = if diffuse > 0. {
                let halfway = unit(std::array::from_fn(|j| v[j] + view[j]));
                dot(n, halfway).max(0.).powf(mat.shine)
            } else {
                0.
            };
            for (j, ch) in c[..3].iter_mut().enumerate() {
                *ch += gain
                    * (l.ambient[j] * mat.ambient[j]
                        + diffuse * l.diffuse[j] * mat.diffuse[j]
                        + spec * l.specular[j] * mat.specular[j]);
            }
        }
        c[3] = mat.diffuse[3];
        c
    }
}
