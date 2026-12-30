//! OpenGL 1.x display lists. Resolve client pointers at compile time. Keep
//! server state such as the matrix stack and texture bindings live at replay.
use super::*;
use std::rc::Rc;
const MAX_BYTES: usize = 16 << 20;
const MAX_OPS: usize = 262144;
const MAX_LISTS: usize = 16384;

enum Command {
    State(Box<str>, Box<[u32]>),
    Attr(usize, [f32; 4]),
    Arrays(Option<u32>, Vec<Vertex>, [bool; 5]),
    Matrix(bool, Mat),
    Image(bool, [u32; 9], Vec<u32>),
    Fog([f32; 4]),
    Light(lighting::Setting),
    Call(u32),
    Calls(Vec<u32>),
    Base(u32),
}
impl Command {
    fn bytes(&self) -> usize {
        size_of::<Self>()
            + match self {
                Self::State(n, a) => n.len() + a.len() * 4,
                Self::Arrays(_, v, _) => v.capacity() * size_of::<Vertex>(),
                Self::Image(_, _, v) | Self::Calls(v) => v.capacity() * 4,
                _ => 0,
            }
    }
}
#[derive(Default)]
struct Definition {
    ops: Vec<Command>,
    bytes: usize,
}
struct Builder {
    name: u32,
    mode: u32,
    inside: bool,
    failed: bool,
    def: Definition,
}
#[derive(Default)]
pub(super) struct Lists {
    pub base: u32,
    next: u32,
    bytes: usize,
    map: BTreeMap<u32, Rc<Definition>>,
    writing: Option<Builder>,
}
impl Lists {
    pub(super) fn mode(&self) -> u32 {
        self.writing.as_ref().map_or(0, |b| b.mode)
    }
    pub(super) fn index(&self) -> u32 {
        self.writing.as_ref().map_or(0, |b| b.name)
    }
    fn delete(&mut self, id: u32) {
        if let Some(prev) = self.map.remove(&id) {
            self.bytes -= prev.bytes;
        }
    }
    fn record(&mut self, c: Command) -> GlResult<bool> {
        let b = self.writing.as_mut().ok_or(OP)?;
        if b.failed || b.def.bytes + c.bytes() > MAX_BYTES || b.def.ops.len() >= MAX_OPS {
            b.failed = true;
            return Err(OOM);
        }
        b.def.bytes += c.bytes();
        b.def.ops.push(c);
        Ok(b.mode == 0x1301)
    }
}

fn offsets(mem: &Memory, a: &[u32]) -> GlResult<Vec<u32>> {
    if a[0] as usize > MAX_OPS {
        return Err(VALUE);
    }
    let size = match a[1] {
        0x1400 | 0x1401 => 1,
        0x1402 | 0x1403 | 0x1407 => 2,
        0x1408 => 3,
        0x1404..=FLOAT | 0x1409 => 4,
        _ => return Err(ENUM),
    };
    if a[0] == 0 {
        return Ok(Vec::new());
    }
    let raw = mem.bytes(a[2], size * a[0] as usize).map_err(|_| OP)?;
    Ok(raw
        .chunks_exact(size)
        .map(|b| match a[1] {
            0x1400 => b[0] as i8 as u32,
            0x1401 => b[0] as u32,
            0x1402 => i16::from_le_bytes([b[0], b[1]]) as u32,
            0x1403 => u16::from_le_bytes([b[0], b[1]]) as u32,
            0x1404 | 0x1405 => u32::from_le_bytes(b.try_into().unwrap()),
            FLOAT => f32::from_le_bytes(b.try_into().unwrap()).round() as i32 as u32,
            _ => b.iter().fold(0, |v, &byte| (v << 8) | byte as u32),
        })
        .collect())
}

impl Context {
    fn capture(&mut self, mem: &Memory, n: &str, a: &[u32]) -> GlResult<Command> {
        if let Some(fmt) = vertex::format(n) {
            let (attr, v) = Self::decode(mem, fmt, a)?;
            return Ok(Command::Attr(attr, v));
        }
        if lighting::handles(n) {
            return Ok(Command::Light(lighting::decode(mem, n, a)?));
        }
        let state = |name: &str, args: &[u32]| Command::State(name.into(), args.into());
        Ok(match n {
            "glCallList" => Command::Call(a[0]),
            "glCallLists" => Command::Calls(offsets(mem, a)?),
            "glListBase" => Command::Base(a[0]),
            "glLoadMatrixf" | "glLoadMatrixd" | "glMultMatrixf" | "glMultMatrixd" => {
                let mut m = ID;
                for (i, x) in m.iter_mut().enumerate() {
                    *x = scalar(
                        mem,
                        a[0],
                        if n.ends_with('f') { FLOAT } else { DOUBLE },
                        i,
                        false,
                    )?;
                }
                Command::Matrix(n.starts_with("glLoad"), m)
            }
            "glArrayElement" | "glDrawArrays" | "glDrawElements" => {
                let (values, enabled) = self.capture_arrays(mem, n, a)?;
                Command::Arrays((n != "glArrayElement").then_some(a[0]), values, enabled)
            }
            "glFogfv" if a[0] == 0xb66 => {
                let mut c = [0.; 4];
                for (i, x) in c.iter_mut().enumerate() {
                    *x = scalar(mem, a[1], FLOAT, i, false)?;
                }
                Command::Fog(c)
            }
            "glFogfv" => state("glFogf", &[a[0], mem.read_u32(a[1]).map_err(|_| OP)?]),
            "glTexEnvfv" | "glTexParameteriv" | "glTexParameterfv" => state(
                n.trim_end_matches('v'),
                &[a[0], a[1], mem.read_u32(a[2]).map_err(|_| OP)?],
            ),
            "glTexImage2D" | "glTexSubImage2D" => {
                let sub = n == "glTexSubImage2D";
                let mut args: [u32; 9] = a.try_into().map_err(|_| OP)?;
                let j = if sub { 4 } else { 3 };
                let (w, h) = (a[j], a[j + 1]);
                if w > 4096 || h > 4096 || (sub && a[8] == 0) {
                    return Err(VALUE);
                }
                if w * h > (MAX_BYTES / 4) as u32 {
                    return Err(OOM);
                }
                let image =
                    texture::pixels(mem, [w, h], a[6], a[7], a[8], self.unpack, self.row_length)?;
                args[8] = 1; // Non-null marker. Replay uses the captured pixels.
                Command::Image(sub, args, image)
            }
            // Only scalar calls may be replayed with unmodified parameters.
            "glBegin"
            | "glEnd"
            | "glClearStencil"
            | "glStencilOp"
            | "glStencilMask"
            | "glStencilFunc"
            | "glPolygonOffset"
            | "glClear"
            | "glEnable"
            | "glDisable"
            | "glDepthFunc"
            | "glDepthMask"
            | "glMatrixMode"
            | "glPushMatrix"
            | "glPopMatrix"
            | "glLoadIdentity"
            | "glCullFace"
            | "glFrontFace"
            | "glPointSize"
            | "glLineWidth"
            | "glShadeModel"
            | "glActiveTexture"
            | "glActiveTextureARB"
            | "glDrawBuffer"
            | "glReadBuffer"
            | "glClearDepth"
            | "glAlphaFunc"
            | "glBlendFunc"
            | "glBindTexture"
            | "glHint"
            | "glFogi"
            | "glFogf"
            | "glPolygonMode"
            | "glTranslatef"
            | "glScalef"
            | "glTexEnvi"
            | "glTexEnvf"
            | "glTexParameteri"
            | "glTexParameterf"
            | "glViewport"
            | "glScissor"
            | "glColorMask"
            | "glClearColor"
            | "glDepthRange"
            | "glRotatef"
            | "glTranslated"
            | "glScaled"
            | "glRotated"
            | "glOrtho"
            | "glFrustum"
            | "gluPerspective"
            | "gluLookAt"
            | "gluOrtho2D"
            | "glCopyTexImage2D"
            | "glCopyTexSubImage2D" => state(n, a),
            _ => return Err(OP),
        })
    }

    fn replay(
        &mut self,
        mem: &mut Memory,
        r: &mut Render,
        seq: &mut u32,
        id: u32,
        depth: usize,
        fuel: &mut usize,
    ) -> GlResult<()> {
        *fuel = fuel.checked_sub(1).ok_or(OOM)?;
        if depth >= 32 {
            return Err(0x503);
        }
        let Some(def) = self.lists.map.get(&id).cloned() else {
            return Ok(());
        };
        for c in &def.ops {
            *fuel = fuel.checked_sub(1 + c.bytes() / 128).ok_or(OOM)?;
            if r.commands.len() > 32 << 20 {
                return Err(OOM);
            }
            match c {
                Command::Call(child) => self.replay(mem, r, seq, *child, depth + 1, fuel)?,
                Command::Calls(offsets) => {
                    let base = self.lists.base;
                    for offset in offsets {
                        self.replay(mem, r, seq, base.wrapping_add(*offset), depth + 1, fuel)?;
                    }
                }
                Command::State(n, a) => {
                    self.call(mem, r, seq, n, a)?;
                }
                Command::Light(s) => self.set_light(*s)?,
                Command::Attr(attr, v) => self.attribute(*attr, *v)?,
                Command::Arrays(mode, v, enabled) => self.replay_arrays(r, *mode, v, *enabled)?,
                _ if self.primitive.is_some() => return Err(OP),
                Command::Base(v) => self.lists.base = *v,
                Command::Fog(c) => self.fog_color = *c,
                Command::Matrix(load, m) => {
                    let i = match self.mode {
                        0x1700 => 0,
                        0x1701 => 1,
                        _ => 2 + self.active,
                    };
                    self.mat[i] = if *load {
                        *m
                    } else {
                        matrix::multiply(&self.mat[i], m)
                    };
                }
                Command::Image(sub, a, pixels) => {
                    let n = if *sub {
                        "glTexSubImage2D"
                    } else {
                        "glTexImage2D"
                    };
                    self.texture(mem, r, seq, n, a, Some(pixels))?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn dispatch(
        &mut self,
        mem: &mut Memory,
        r: &mut Render,
        seq: &mut u32,
        n: &str,
        a: &[u32],
    ) -> GlResult<u32> {
        let inside =
            self.primitive.is_some() || self.lists.writing.as_ref().is_some_and(|b| b.inside);
        let l = &mut self.lists;
        match n {
            "glGenLists" | "glDeleteLists" | "glIsList" | "glNewList" | "glEndList"
            | "glListBase"
                if inside =>
            {
                return Err(OP)
            }
            "glIsList" => return Ok(l.map.contains_key(&a[0]) as u32),
            "glGenLists" => {
                let count = a[0];
                if (count as i32) < 0 {
                    return Err(VALUE);
                }
                if count == 0 || count > MAX_LISTS as u32 {
                    return Ok(0);
                }
                let mut id = l.next.max(1);
                while let Some((&taken, _)) = l.map.range(id..).next() {
                    if taken - id >= count {
                        break;
                    }
                    id = taken.checked_add(1).ok_or(OOM)?;
                }
                l.next = id.checked_add(count).ok_or(OOM)?;
                return Ok(id);
            }
            "glDeleteLists" => {
                if (a[1] as i32) < 0 {
                    return Err(VALUE);
                }
                let ids: Vec<_> = l
                    .map
                    .range(a[0]..)
                    .map(|(&id, _)| id)
                    .take_while(|id| *id - a[0] < a[1])
                    .collect();
                for id in ids {
                    l.delete(id)
                }
                return Ok(0);
            }
            "glNewList" => {
                if l.writing.is_some() {
                    return Err(OP);
                }
                if a[0] == 0 {
                    return Err(VALUE);
                }
                if !matches!(a[1], 0x1300 | 0x1301) {
                    return Err(ENUM);
                }
                l.writing = Some(Builder {
                    name: a[0],
                    mode: a[1],
                    inside: false,
                    failed: false,
                    def: Default::default(),
                });
                return Ok(0);
            }
            "glEndList" => {
                let b = l.writing.take().ok_or(OP)?;
                let old = l.map.get(&b.name);
                if b.failed
                    || (old.is_none() && l.map.len() >= MAX_LISTS)
                    || l.bytes - old.map_or(0, |o| o.bytes) + b.def.bytes > MAX_BYTES
                {
                    return Err(OOM);
                }
                l.delete(b.name);
                l.bytes += b.def.bytes;
                l.map.insert(b.name, Rc::new(b.def));
                return Ok(0);
            }
            _ => {}
        }
        // Queries, client state, pixel storage and readbacks always execute.
        if let Some(b) = l.writing.as_mut() {
            if n.starts_with("glGet")
                || n.starts_with("glIs")
                || n.starts_with("glClient")
                || n.ends_with("Pointer")
                || n.ends_with("ClientState")
                || matches!(
                    n,
                    "glPixelStorei"
                        | "glGenTextures"
                        | "glDeleteTextures"
                        | "glReadPixels"
                        | "glFlush"
                        | "glFinish"
                )
            {
                return self.call(mem, r, seq, n, a);
            }
            match n {
                "glBegin" if !b.inside && a[0] <= 9 => b.inside = true,
                "glEnd" if b.inside => b.inside = false,
                "glBegin" | "glEnd" => return Err(OP),
                _ if b.inside
                    && !matches!(n, "glCallList" | "glCallLists" | "glArrayElement")
                    && !n.starts_with("glMaterial")
                    && vertex::format(n).is_none() =>
                {
                    return Err(OP)
                }
                _ => {}
            }
            let c = self.capture(mem, n, a)?;
            if !self.lists.record(c)? {
                return Ok(0);
            }
        }
        let mut fuel = MAX_OPS;
        match n {
            "glCallList" => self.replay(mem, r, seq, a[0], 0, &mut fuel)?,
            "glCallLists" => {
                let base = self.lists.base;
                for v in offsets(mem, a)? {
                    self.replay(mem, r, seq, base.wrapping_add(v), 0, &mut fuel)?;
                }
            }
            "glListBase" => self.lists.base = a[0],
            _ => return self.call(mem, r, seq, n, a),
        }
        Ok(0)
    }
}
