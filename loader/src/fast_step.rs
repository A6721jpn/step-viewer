// Display-only reader for STEP parts and assemblies.
// Reads STEP geometry, topology, and producer PCURVEs directly into a SolidCore B-rep
// record for pure-Rust tessellation via `solidcore-tess`, falling back cleanly on any
// unsupported construct or unverified pcurve.

use rayon::prelude::*;
use solidcore::eval::{CurveEval, SurfaceEval};
use solidcore_record::brep::{
    self, Brep, Curve, Curve2, Edge, EdgeUseRef, Face, Frame, Loop, OrientedEdge, OrientedFace,
    Region, Shell, Surface, Vertex,
};
use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

#[path = "layout.rs"]
mod layout;
#[path = "recover.rs"]
mod recover;
pub use layout::{DisplayPart, IDENTITY};

type FastResult<T> = Result<T, String>;

const MAX_FAST_ID: u32 = 4_000_000;
// Millimetres. Reject suspect boundaries before passing a display record to the mesher.
const MAX_BOUNDARY_GAP: f64 = 0.015;

struct ScanTable<'a> {
    bytes: &'a [u8],
    dense: Vec<(u32, u32)>,
    sparse: HashMap<u32, (u32, u32)>,
    solids: Vec<u32>,
    structure: Vec<u32>,
    needs_layout: bool,
    unit_context: u32,
    face_count: usize,
}

impl<'a> ScanTable<'a> {
    fn scan(bytes: &'a [u8]) -> FastResult<Self> {
        let mut entries: Vec<(u32, u32, u32)> = Vec::with_capacity(bytes.len() / 64);
        let mut max_id = 0u32;
        let mut solids = Vec::new();
        let mut structure = Vec::new();
        let mut needs_layout = false;
        let mut unit_context = None;
        let mut ended = false;
        let mut face_count = 0;

        let n = bytes.len();
        let mut pos = 0usize;

        while pos < n {
            // Find next "DATA;" outside strings/comments
            let Some(data_start) = find_data_section(bytes, pos) else {
                break;
            };
            if ended {
                return Err("multiple STEP data sections".into());
            }
            pos = data_start;

            while pos < n {
                pos = skip_ws_and_comments(bytes, pos);
                if pos >= n {
                    break;
                }
                if bytes[pos] == b'#' {
                    pos += 1;
                    let id_start = pos;
                    while pos < n && bytes[pos].is_ascii_digit() {
                        pos += 1;
                    }
                    if pos == id_start {
                        return Err("malformed entity id".into());
                    }
                    let id = parse_u32_ascii(&bytes[id_start..pos])
                        .ok_or_else(|| "entity id overflow".to_string())?;
                    pos = skip_ws_and_comments(bytes, pos);
                    if pos >= n || bytes[pos] != b'=' {
                        return Err(format!("expected '=' after #{id}"));
                    }
                    pos += 1;
                    pos = skip_ws_and_comments(bytes, pos);
                    let body_start = pos;
                    let body_end = scan_to_semicolon(bytes, pos)?;
                    pos = body_end + 1;

                    let mut trim_end = body_end;
                    while trim_end > body_start && bytes[trim_end - 1].is_ascii_whitespace() {
                        trim_end -= 1;
                    }
                    let body = &bytes[body_start..trim_end];
                    if id > max_id {
                        max_id = id;
                    }
                    entries.push((id, body_start as u32, trim_end as u32));

                    // Fast prefix classification
                    if body.starts_with(b"ADVANCED_FACE") || body.starts_with(b"FACE_SURFACE") {
                        face_count += 1;
                    } else if body.starts_with(b"MANIFOLD_SOLID_BREP")
                        || body.starts_with(b"SHELL_BASED_SURFACE_MODEL")
                    {
                        solids.push(id);
                        structure.push(id);
                    } else if body.starts_with(b"GLOBAL_UNIT_ASSIGNED_CONTEXT")
                        || (body.starts_with(b"(")
                            && contains_bytes(body, b"GLOBAL_UNIT_ASSIGNED_CONTEXT"))
                    {
                        needs_layout |= unit_context.replace(id).is_some();
                        structure.push(id);
                    } else if body.starts_with(b"(") {
                        if contains_bytes(body, b"SOLID_BREP")
                            || contains_bytes(body, b"SURFACE_MODEL")
                        {
                            return Err("complex solid".into());
                        }
                        if contains_bytes(body, b"REPRESENTATION_RELATIONSHIP")
                            || contains_bytes(body, b"SHAPE_REPRESENTATION")
                            || contains_bytes(body, b"TRANSFORMATION")
                            || contains_bytes(body, b"ASSEMBLY_USAGE")
                            || contains_bytes(body, b"INVISIBILITY")
                        {
                            needs_layout = true;
                            structure.push(id);
                        }
                    } else if body.starts_with(b"BREP_WITH_VOIDS")
                        || body.starts_with(b"FACETED_BREP")
                        || body.starts_with(b"TESSELLATED_")
                        || body.starts_with(b"CSG_SOLID")
                        || body.starts_with(b"CURVE_REPLICA")
                        || body.starts_with(b"SURFACE_REPLICA")
                    {
                        return Err("unsupported geometry".into());
                    } else if body.starts_with(b"INVISIBILITY")
                        || body.starts_with(b"CONTEXT_DEPENDENT_INVISIBILITY")
                        || body.starts_with(b"MAPPED_ITEM")
                        || body.starts_with(b"ITEM_DEFINED_TRANSFORMATION")
                        || body.starts_with(b"NEXT_ASSEMBLY_USAGE_OCCURRENCE")
                        || body.starts_with(b"ASSEMBLY_COMPONENT_USAGE")
                        || body.starts_with(b"SPECIFIED_HIGHER_USAGE_OCCURRENCE")
                        || body.starts_with(b"CARTESIAN_TRANSFORMATION_OPERATOR")
                        || body.starts_with(b"CONTEXT_DEPENDENT_SHAPE_REPRESENTATION")
                        || body.starts_with(b"REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION")
                    {
                        needs_layout = true;
                        structure.push(id);
                    } else if body.starts_with(b"SHAPE_")
                        || body.starts_with(b"ADVANCED_BREP_SHAPE_REPRESENTATION")
                        || body.starts_with(b"MANIFOLD_SURFACE_SHAPE_REPRESENTATION")
                        || body.starts_with(b"PRODUCT_DEFINITION")
                        || body.starts_with(b"REPRESENTATION_RELATIONSHIP")
                        || body.starts_with(b"REPRESENTATION(")
                        || body.starts_with(b"REPRESENTATION ")
                    {
                        structure.push(id);
                    }
                } else if starts_with_keyword_ci(bytes, pos, b"ENDSEC") {
                    ended = true;
                    pos = scan_to_semicolon(bytes, pos)? + 1;
                    break;
                } else {
                    // Unexpected token in DATA section
                    return Err("unexpected token in DATA section".into());
                }
            }
        }

        if !ended {
            return Err("incomplete STEP data".into());
        }
        if solids.is_empty() {
            return Err("no solid or surface model".into());
        }
        needs_layout |= solids.len() > 1;
        let unit_context = unit_context.ok_or("no unit context")?;

        let (dense, sparse) = if max_id <= MAX_FAST_ID {
            let mut dense = vec![(0u32, 0u32); max_id as usize + 1];
            for (id, s, e) in entries {
                let slot = &mut dense[id as usize];
                if slot.0 != 0 {
                    return Err("duplicate entity ID".into());
                }
                *slot = (s, e);
            }
            (dense, HashMap::new())
        } else {
            let mut sparse = HashMap::with_capacity(entries.len());
            for (id, s, e) in entries {
                if sparse.insert(id, (s, e)).is_some() {
                    return Err("duplicate entity ID".into());
                }
            }
            (Vec::new(), sparse)
        };

        Ok(Self {
            bytes,
            dense,
            sparse,
            solids,
            structure,
            needs_layout,
            unit_context,
            face_count,
        })
    }

    #[inline]
    fn get(&self, id: u32) -> FastResult<&'a [u8]> {
        let range = if !self.dense.is_empty() {
            self.dense.get(id as usize).copied().filter(|&(s, e)| s < e)
        } else {
            self.sparse.get(&id).copied()
        };
        let (s, e) = range.ok_or_else(|| format!("missing entity #{id}"))?;
        Ok(&self.bytes[s as usize..e as usize])
    }
}

fn find_data_section(bytes: &[u8], mut pos: usize) -> Option<usize> {
    let n = bytes.len();
    while pos < n {
        pos = skip_ws_and_comments(bytes, pos);
        if pos >= n {
            return None;
        }
        if bytes[pos] == b'\'' {
            pos = skip_string(bytes, pos)?;
            continue;
        }
        if starts_with_keyword_ci(bytes, pos, b"DATA") {
            let after = skip_ws_and_comments(bytes, pos + 4);
            if after < n && bytes[after] == b';' {
                return Some(after + 1);
            }
        }
        pos += 1;
    }
    None
}

fn starts_with_keyword_ci(bytes: &[u8], pos: usize, kw: &[u8]) -> bool {
    if pos + kw.len() > bytes.len() {
        return false;
    }
    if pos > 0 && (bytes[pos - 1].is_ascii_alphanumeric() || bytes[pos - 1] == b'_') {
        return false;
    }
    for (a, b) in bytes[pos..pos + kw.len()].iter().zip(kw) {
        if a.to_ascii_uppercase() != *b {
            return false;
        }
    }
    let end = pos + kw.len();
    end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
}

#[inline]
fn skip_ws_and_comments(bytes: &[u8], mut pos: usize) -> usize {
    let n = bytes.len();
    loop {
        while pos < n && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos + 1 < n && bytes[pos] == b'/' && bytes[pos + 1] == b'*' {
            pos += 2;
            while pos + 1 < n && !(bytes[pos] == b'*' && bytes[pos + 1] == b'/') {
                pos += 1;
            }
            pos = (pos + 2).min(n);
            continue;
        }
        return pos;
    }
}

#[inline]
fn skip_string(bytes: &[u8], mut pos: usize) -> Option<usize> {
    let n = bytes.len();
    if pos >= n || bytes[pos] != b'\'' {
        return None;
    }
    pos += 1;
    while pos < n {
        if bytes[pos] == b'\'' {
            if pos + 1 < n && bytes[pos + 1] == b'\'' {
                pos += 2;
                continue;
            }
            return Some(pos + 1);
        }
        pos += 1;
    }
    None
}

#[inline]
fn scan_to_semicolon(bytes: &[u8], mut pos: usize) -> FastResult<usize> {
    let n = bytes.len();
    while pos < n {
        match bytes[pos] {
            b';' => return Ok(pos),
            b'\'' => {
                pos = skip_string(bytes, pos).ok_or_else(|| "unterminated string".to_string())?;
            }
            b'/' if pos + 1 < n && bytes[pos + 1] == b'*' => {
                pos += 2;
                while pos + 1 < n && !(bytes[pos] == b'*' && bytes[pos + 1] == b'/') {
                    pos += 1;
                }
                if pos + 1 >= n {
                    return Err("unterminated comment".into());
                }
                pos += 2;
            }
            _ => pos += 1,
        }
    }
    Err("unterminated statement".into())
}

#[inline]
fn parse_u32_ascii(b: &[u8]) -> Option<u32> {
    let mut v = 0u32;
    for &c in b {
        v = v.checked_mul(10)?.checked_add((c - b'0') as u32)?;
    }
    Some(v)
}

#[inline]
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let first = needle[0];
    let mut i = 0;
    let limit = haystack.len() - needle.len();
    while i <= limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return true;
        }
        i += 1;
    }
    false
}

struct Cur<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Cur<'a> {
    #[inline]
    fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }

    #[inline]
    fn ws(&mut self) {
        self.p = skip_ws_and_comments(self.b, self.p);
    }

    #[inline]
    fn eat(&mut self, ch: u8) -> bool {
        self.ws();
        if self.b.get(self.p) == Some(&ch) {
            self.p += 1;
            true
        } else {
            false
        }
    }

    #[inline]
    fn expect(&mut self, ch: u8) -> FastResult<()> {
        if self.eat(ch) {
            Ok(())
        } else {
            Err(format!("expected '{}'", ch as char))
        }
    }

    #[inline]
    fn ident(&mut self) -> &'a [u8] {
        self.ws();
        let start = self.p;
        while self.p < self.b.len()
            && (self.b[self.p].is_ascii_alphanumeric() || self.b[self.p] == b'_')
        {
            self.p += 1;
        }
        &self.b[start..self.p]
    }

    #[inline]
    fn skip_str(&mut self) -> FastResult<()> {
        self.ws();
        self.p = skip_string(self.b, self.p).ok_or_else(|| "expected string".to_string())?;
        Ok(())
    }

    fn skip_val(&mut self) -> FastResult<()> {
        self.ws();
        let Some(c) = self.b.get(self.p).copied() else {
            return Err("unexpected end of value".into());
        };
        match c {
            b'\'' => self.skip_str(),
            b'(' => {
                self.p += 1;
                let mut depth = 1usize;
                while self.p < self.b.len() && depth > 0 {
                    match self.b[self.p] {
                        b'\'' => {
                            self.p = skip_string(self.b, self.p)
                                .ok_or_else(|| "unterminated string".to_string())?;
                        }
                        b'/' if self.p + 1 < self.b.len() && self.b[self.p + 1] == b'*' => {
                            self.p = skip_ws_and_comments(self.b, self.p);
                        }
                        b'(' => {
                            depth += 1;
                            self.p += 1;
                        }
                        b')' => {
                            depth -= 1;
                            self.p += 1;
                        }
                        _ => self.p += 1,
                    }
                }
                if depth == 0 {
                    Ok(())
                } else {
                    Err("unbalanced parens".into())
                }
            }
            _ => {
                while self.p < self.b.len() {
                    let ch = self.b[self.p];
                    if ch == b',' || ch == b')' {
                        break;
                    }
                    if ch == b'(' {
                        // Typed value e.g. LENGTH_MEASURE(1.0)
                        self.skip_val()?;
                        break;
                    }
                    self.p += 1;
                }
                Ok(())
            }
        }
    }

    #[inline]
    fn ref_id(&mut self) -> FastResult<u32> {
        self.expect(b'#')?;
        let start = self.p;
        while self.p < self.b.len() && self.b[self.p].is_ascii_digit() {
            self.p += 1;
        }
        if self.p == start {
            return Err("expected ref digits".into());
        }
        parse_u32_ascii(&self.b[start..self.p]).ok_or_else(|| "ref id overflow".into())
    }

    #[inline]
    fn opt_ref_id(&mut self) -> FastResult<Option<u32>> {
        if self.eat(b'$') {
            return Ok(None);
        }
        self.ref_id().map(Some)
    }

    #[inline]
    fn f64(&mut self) -> FastResult<f64> {
        self.ws();
        // Handle typed measure like LENGTH_MEASURE(1.0)
        if self.p < self.b.len() && self.b[self.p].is_ascii_alphabetic() {
            let _ = self.ident();
            self.expect(b'(')?;
            self.ws();
            if self.b.get(self.p).is_some_and(u8::is_ascii_alphabetic) {
                return Err("nested measure".into());
            }
            let v = self.f64()?;
            self.expect(b')')?;
            return Ok(v);
        }
        let start = self.p;
        while self.p < self.b.len() {
            let c = self.b[self.p];
            if c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.' | b'e' | b'E') {
                self.p += 1;
            } else {
                break;
            }
        }
        let s = std::str::from_utf8(&self.b[start..self.p]).map_err(|_| "bad float utf8")?;
        let v: f64 = s.parse().map_err(|_| format!("bad float '{s}'"))?;
        if !v.is_finite() {
            return Err("non-finite float".into());
        }
        Ok(v)
    }

    #[inline]
    fn usize_val(&mut self) -> FastResult<usize> {
        self.ws();
        let start = self.p;
        while self.p < self.b.len() && self.b[self.p].is_ascii_digit() {
            self.p += 1;
        }
        let s = std::str::from_utf8(&self.b[start..self.p]).map_err(|_| "bad int utf8")?;
        let n = s.parse::<usize>().map_err(|_| "bad integer")?;
        if n > 65 {
            return Err("unsupported degree or multiplicity".into());
        }
        Ok(n)
    }

    #[inline]
    fn enum_ident(&mut self) -> FastResult<&'a [u8]> {
        self.expect(b'.')?;
        let id = self.ident();
        self.expect(b'.')?;
        Ok(id)
    }

    #[inline]
    fn bool_val(&mut self) -> FastResult<bool> {
        match self.enum_ident()? {
            b"T" => Ok(true),
            b"F" => Ok(false),
            other => Err(format!(
                "expected bool enum, got {:?}",
                std::str::from_utf8(other)
            )),
        }
    }

    fn ref_list(&mut self) -> FastResult<Vec<u32>> {
        self.expect(b'(')?;
        let mut out = Vec::new();
        if self.eat(b')') {
            return Ok(out);
        }
        loop {
            out.push(self.ref_id()?);
            if self.eat(b',') {
                continue;
            }
            self.expect(b')')?;
            return Ok(out);
        }
    }

    fn f64_list(&mut self) -> FastResult<Vec<f64>> {
        self.expect(b'(')?;
        let mut out = Vec::new();
        if self.eat(b')') {
            return Ok(out);
        }
        loop {
            out.push(self.f64()?);
            if self.eat(b',') {
                continue;
            }
            self.expect(b')')?;
            return Ok(out);
        }
    }

    fn usize_list(&mut self) -> FastResult<Vec<usize>> {
        self.expect(b'(')?;
        let mut out = Vec::new();
        if self.eat(b')') {
            return Ok(out);
        }
        loop {
            out.push(self.usize_val()?);
            if self.eat(b',') {
                continue;
            }
            self.expect(b')')?;
            return Ok(out);
        }
    }

    fn comma(&mut self) -> FastResult<()> {
        self.expect(b',')
    }
}

#[derive(Clone, Copy, Debug)]
struct Units {
    len: f64,
    ang: f64,
    tol: f64,
}

fn read_units(scan: &ScanTable<'_>) -> FastResult<Units> {
    let body = scan.get(scan.unit_context)?;
    let context = |keyword: &[u8]| -> FastResult<Vec<u32>> {
        let i = find_subslice(body, keyword).ok_or("missing STEP context")?;
        let mut c = Cur::new(&body[i + keyword.len()..]);
        c.expect(b'(')?;
        c.ref_list()
    };
    let (mut len, mut ang) = (None, None);
    for id in context(b"GLOBAL_UNIT_ASSIGNED_CONTEXT")? {
        let (length, angle, factor) = read_unit_factor(scan, id, 0).ok_or("unsupported units")?;
        if !factor.is_finite() || factor <= 0. {
            return Err("invalid units".into());
        }
        if length {
            len = Some(factor);
        }
        if angle {
            ang = Some(factor);
        }
    }
    let len = len.ok_or("unknown length unit")?;
    let ang = ang.ok_or("unknown plane angle unit")?;
    let mut tol = 1e-3;
    if contains_bytes(body, b"GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT") {
        for id in context(b"GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT")? {
            let mut c = Cur::new(scan.get(id)?);
            if c.ident() != b"UNCERTAINTY_MEASURE_WITH_UNIT" {
                continue;
            }
            c.expect(b'(')?;
            let v = c.f64()?;
            c.comma()?;
            if let Some((true, _, factor)) = read_unit_factor(scan, c.ref_id()?, 0) {
                let t = v * factor;
                if t.is_finite() && t > 0. {
                    tol = t.max(1e-7);
                }
            }
        }
    }
    Ok(Units { len, ang, tol })
}

fn read_unit_factor(scan: &ScanTable<'_>, id: u32, depth: usize) -> Option<(bool, bool, f64)> {
    if depth > 4 {
        return None;
    }
    let body = scan.get(id).ok()?;
    let is_len = contains_bytes(body, b"LENGTH_UNIT");
    let is_ang = contains_bytes(body, b"PLANE_ANGLE_UNIT");
    if !is_len && !is_ang {
        return Some((false, false, 1.0));
    }
    if let Some(pos) = find_subslice(body, b"SI_UNIT") {
        let mut c = Cur::new(&body[pos + 7..]);
        c.expect(b'(').ok()?;
        let prefix = if c.eat(b'$') {
            1.0
        } else {
            match c.enum_ident().ok()? {
                b"EXA" => 1e18,
                b"PETA" => 1e15,
                b"TERA" => 1e12,
                b"GIGA" => 1e9,
                b"MEGA" => 1e6,
                b"KILO" => 1e3,
                b"HECTO" => 1e2,
                b"DECA" => 1e1,
                b"DECI" => 1e-1,
                b"CENTI" => 1e-2,
                b"MILLI" => 1e-3,
                b"MICRO" => 1e-6,
                b"NANO" => 1e-9,
                _ => return None,
            }
        };
        c.comma().ok()?;
        let base = match c.enum_ident().ok()? {
            b"METRE" => 1000.0,
            b"RADIAN" => 1.0,
            _ => return None,
        };
        return Some((is_len, is_ang, prefix * base));
    }
    if let Some(pos) = find_subslice(body, b"CONVERSION_BASED_UNIT") {
        let mut c = Cur::new(&body[pos + b"CONVERSION_BASED_UNIT".len()..]);
        c.expect(b'(').ok()?;
        c.skip_val().ok()?;
        c.comma().ok()?;
        let m_id = c.ref_id().ok()?;
        let mb = scan.get(m_id).ok()?;
        let mut mc = Cur::new(mb);
        let _ = mc.ident();
        mc.expect(b'(').ok()?;
        let val = mc.f64().ok()?;
        mc.comma().ok()?;
        let base_id = mc.ref_id().ok()?;
        let (_, _, f) = read_unit_factor(scan, base_id, depth + 1)?;
        return Some((is_len, is_ang, val * f));
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let first = needle[0];
    let limit = haystack.len() - needle.len();
    for i in 0..=limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
    }
    None
}

// --- Vector math helpers ---

#[inline]
fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn scale3(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn len3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

#[inline]
fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    len3(sub3(a, b))
}

#[inline]
fn norm3(a: [f64; 3]) -> FastResult<[f64; 3]> {
    let l = len3(a);
    if l > 1e-15 {
        Ok(scale3(a, 1.0 / l))
    } else {
        Err("zero-length vector".into())
    }
}

#[inline]
fn dist2(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

// --- Direct STEP Geometry Parsers ---

fn read_point3(scan: &ScanTable<'_>, id: u32, len: f64) -> FastResult<[f64; 3]> {
    let mut c = Cur::new(scan.get(id)?);
    if c.ident() != b"CARTESIAN_POINT" {
        return Err(format!("#{id}: expected CARTESIAN_POINT"));
    }
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    c.expect(b'(')?;
    let x = c.f64()? * len;
    c.comma()?;
    let y = c.f64()? * len;
    c.comma()?;
    let z = c.f64()? * len;
    Ok([x, y, z])
}

fn read_point2(scan: &ScanTable<'_>, id: u32) -> FastResult<[f64; 2]> {
    let mut c = Cur::new(scan.get(id)?);
    if c.ident() != b"CARTESIAN_POINT" {
        return Err(format!("#{id}: expected 2D CARTESIAN_POINT"));
    }
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    c.expect(b'(')?;
    let x = c.f64()?;
    c.comma()?;
    let y = c.f64()?;
    Ok([x, y])
}

fn read_dir3(scan: &ScanTable<'_>, id: u32) -> FastResult<[f64; 3]> {
    let mut c = Cur::new(scan.get(id)?);
    if c.ident() != b"DIRECTION" {
        return Err(format!("#{id}: expected DIRECTION"));
    }
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    c.expect(b'(')?;
    let x = c.f64()?;
    c.comma()?;
    let y = c.f64()?;
    let z = if c.eat(b',') { c.f64()? } else { 0.0 };
    norm3([x, y, z])
}

fn read_dir2(scan: &ScanTable<'_>, id: u32) -> FastResult<[f64; 2]> {
    let mut c = Cur::new(scan.get(id)?);
    if c.ident() != b"DIRECTION" {
        return Err(format!("#{id}: expected 2D DIRECTION"));
    }
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    c.expect(b'(')?;
    let x = c.f64()?;
    c.comma()?;
    let y = c.f64()?;
    let l = x.hypot(y);
    if l > 1e-15 {
        Ok([x / l, y / l])
    } else {
        Err("zero 2D direction".into())
    }
}

fn read_vec3(scan: &ScanTable<'_>, id: u32, len: f64) -> FastResult<[f64; 3]> {
    let mut c = Cur::new(scan.get(id)?);
    if c.ident() != b"VECTOR" {
        return Err(format!("#{id}: expected VECTOR"));
    }
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    let d = read_dir3(scan, c.ref_id()?)?;
    c.comma()?;
    let mag = c.f64()? * len;
    Ok(scale3(d, mag))
}

fn read_vec2(scan: &ScanTable<'_>, id: u32) -> FastResult<[f64; 2]> {
    let mut c = Cur::new(scan.get(id)?);
    if c.ident() != b"VECTOR" {
        return Err(format!("#{id}: expected 2D VECTOR"));
    }
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    let d = read_dir2(scan, c.ref_id()?)?;
    c.comma()?;
    let mag = c.f64()?;
    Ok([d[0] * mag, d[1] * mag])
}

fn read_placement3(scan: &ScanTable<'_>, id: u32, len: f64) -> FastResult<Frame> {
    let mut c = Cur::new(scan.get(id)?);
    if c.ident() != b"AXIS2_PLACEMENT_3D" {
        return Err(format!("#{id}: expected AXIS2_PLACEMENT_3D"));
    }
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    let origin = read_point3(scan, c.ref_id()?, len)?;
    let mut z = [0.0, 0.0, 1.0];
    let mut x_raw: Option<[f64; 3]> = None;
    if c.eat(b',') {
        if let Some(zid) = c.opt_ref_id()? {
            z = read_dir3(scan, zid)?;
        }
        if c.eat(b',') {
            if let Some(xid) = c.opt_ref_id()? {
                x_raw = Some(read_dir3(scan, xid)?);
            }
        }
    }
    let x = if let Some(xr) = x_raw {
        // Gram-Schmidt orthogonalize x against z
        let proj = sub3(xr, scale3(z, dot3(xr, z)));
        norm3(proj)?
    } else {
        let up = if z[0].abs() < 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        norm3(cross3(up, z))?
    };
    let y = norm3(cross3(z, x))?;
    Ok(Frame {
        origin,
        x_axis: x,
        y_axis: y,
    })
}

fn read_placement2(scan: &ScanTable<'_>, id: u32) -> FastResult<([f64; 2], [f64; 2], [f64; 2])> {
    let mut c = Cur::new(scan.get(id)?);
    if c.ident() != b"AXIS2_PLACEMENT_2D" {
        return Err(format!("#{id}: expected AXIS2_PLACEMENT_2D"));
    }
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    let origin = read_point2(scan, c.ref_id()?)?;
    let mut x = [1.0, 0.0];
    if c.eat(b',') {
        if let Some(xid) = c.opt_ref_id()? {
            x = read_dir2(scan, xid)?;
        }
    }
    let y = [-x[1], x[0]];
    Ok((origin, x, y))
}

fn expand_knots(mults: &[usize], vals: &[f64]) -> FastResult<Vec<f64>> {
    if mults.len() != vals.len() || vals.is_empty() {
        return Err("mismatched knot multiplicities".into());
    }
    if mults.iter().any(|&m| m == 0 || m > 65) || vals.windows(2).any(|k| k[0] >= k[1]) {
        return Err("unsupported knot multiplicity or order".into());
    }
    let total: usize = mults.iter().sum();
    if total > 1_000_000 {
        return Err("too many knots".into());
    }
    let mut out = Vec::with_capacity(total);
    for (&m, &v) in mults.iter().zip(vals) {
        for _ in 0..m {
            out.push(v);
        }
    }
    Ok(out)
}

fn uniform_knots(degree: usize, n_ctrl: usize, quasi: bool) -> FastResult<Vec<f64>> {
    if degree == 0 || degree >= n_ctrl {
        return Err("bad uniform spline degree".into());
    }
    let n_knots = n_ctrl + degree + 1;
    if quasi {
        let mut knots = Vec::with_capacity(n_knots);
        let spans = n_ctrl - degree;
        for _ in 0..=degree {
            knots.push(0.0);
        }
        for i in 1..spans {
            knots.push(i as f64);
        }
        for _ in 0..=degree {
            knots.push(spans as f64);
        }
        Ok(knots)
    } else {
        Ok((0..n_knots).map(|i| i as f64).collect())
    }
}

fn read_curve3(scan: &ScanTable<'_>, id: u32, u: Units, depth: usize) -> FastResult<Curve> {
    if depth > 12 {
        return Err("curve nesting too deep".into());
    }
    let body = scan.get(id)?;
    if body.starts_with(b"(") {
        return read_complex_bspline_curve3(scan, body, u);
    }
    let mut c = Cur::new(body);
    let name = c.ident();
    c.expect(b'(')?;
    match name {
        b"SURFACE_CURVE"
        | b"SEAM_CURVE"
        | b"INTERSECTION_CURVE"
        | b"BOUNDED_SURFACE_CURVE"
        | b"TRIMMED_CURVE" => {
            c.skip_val()?;
            c.comma()?;
            let inner = c.ref_id()?;
            read_curve3(scan, inner, u, depth + 1)
        }
        b"LINE" => {
            c.skip_val()?;
            c.comma()?;
            let origin = read_point3(scan, c.ref_id()?, u.len)?;
            c.comma()?;
            let dir = read_vec3(scan, c.ref_id()?, u.len)?;
            Ok(Curve::Line {
                start: origin,
                end: add3(origin, dir),
            })
        }
        b"CIRCLE" => {
            c.skip_val()?;
            c.comma()?;
            let frame = read_placement3(scan, c.ref_id()?, u.len)?;
            c.comma()?;
            let radius = c.f64()? * u.len;
            Ok(Curve::Circle { frame, radius })
        }
        b"ELLIPSE" => {
            c.skip_val()?;
            c.comma()?;
            let frame = read_placement3(scan, c.ref_id()?, u.len)?;
            c.comma()?;
            let r1 = c.f64()? * u.len;
            c.comma()?;
            let r2 = c.f64()? * u.len;
            Ok(Curve::Ellipse {
                frame,
                radii: [r1, r2],
            })
        }
        b"POLYLINE" => {
            c.skip_val()?;
            c.comma()?;
            let pids = c.ref_list()?;
            let mut points = Vec::with_capacity(pids.len());
            for pid in pids {
                points.push(read_point3(scan, pid, u.len)?);
            }
            Ok(Curve::Polyline { points })
        }
        b"B_SPLINE_CURVE_WITH_KNOTS" => {
            c.skip_val()?;
            c.comma()?;
            let degree = c.usize_val()?;
            c.comma()?;
            let pids = c.ref_list()?;
            c.comma()?;
            c.skip_val()?; // curve_form
            c.comma()?;
            c.skip_val()?; // closed_curve
            c.comma()?;
            c.skip_val()?; // self_intersect
            c.comma()?;
            let mults = c.usize_list()?;
            c.comma()?;
            let kvals = c.f64_list()?;
            let knots = expand_knots(&mults, &kvals)?;
            if knots.len() != pids.len() + degree + 1 {
                return Err(format!("#{id}: bad spline knot count"));
            }
            let mut points = Vec::with_capacity(pids.len());
            for pid in pids {
                points.push(read_point3(scan, pid, u.len)?);
            }
            Ok(Curve::Spline { knots, points })
        }
        b"BEZIER_CURVE" | b"QUASI_UNIFORM_CURVE" | b"UNIFORM_CURVE" => {
            c.skip_val()?;
            c.comma()?;
            let degree = c.usize_val()?;
            c.comma()?;
            let pids = c.ref_list()?;
            let mut points = Vec::with_capacity(pids.len());
            for pid in pids {
                points.push(read_point3(scan, pid, u.len)?);
            }
            let knots = uniform_knots(degree, points.len(), name != b"UNIFORM_CURVE")?;
            Ok(Curve::Spline { knots, points })
        }
        other => Err(format!(
            "#{id}: unsupported 3D curve {:?}",
            std::str::from_utf8(other)
        )),
    }
}

fn read_complex_bspline_curve3(scan: &ScanTable<'_>, body: &[u8], u: Units) -> FastResult<Curve> {
    let mut c = Cur::new(body);
    c.expect(b'(')?;
    let mut degree = 0usize;
    let mut pids: Option<Vec<u32>> = None;
    let mut knots: Option<Vec<f64>> = None;
    let mut weights: Option<Vec<f64>> = None;
    let mut is_uniform = false;
    let mut is_quasi = false;

    while !c.eat(b')') {
        let name = c.ident();
        if name.is_empty() {
            return Err("malformed complex 3D curve".into());
        }
        c.expect(b'(')?;
        match name {
            b"B_SPLINE_CURVE" => {
                degree = c.usize_val()?;
                c.comma()?;
                pids = Some(c.ref_list()?);
                while !c.eat(b')') {
                    if c.eat(b',') {
                        c.skip_val()?;
                    } else {
                        return Err("bad B_SPLINE_CURVE part".into());
                    }
                }
            }
            b"B_SPLINE_CURVE_WITH_KNOTS" => {
                let mults = c.usize_list()?;
                c.comma()?;
                let kvals = c.f64_list()?;
                knots = Some(expand_knots(&mults, &kvals)?);
                while !c.eat(b')') {
                    if c.eat(b',') {
                        c.skip_val()?;
                    } else {
                        return Err("bad B_SPLINE_CURVE_WITH_KNOTS part".into());
                    }
                }
            }
            b"RATIONAL_B_SPLINE_CURVE" => {
                weights = Some(c.f64_list()?);
                c.expect(b')')?;
            }
            b"QUASI_UNIFORM_CURVE" | b"BEZIER_CURVE" => {
                is_quasi = true;
                c.expect(b')')?;
            }
            b"UNIFORM_CURVE" => {
                is_uniform = true;
                c.expect(b')')?;
            }
            _ => {
                // Skip part args up to matching ')'
                let mut depth = 1usize;
                while c.p < c.b.len() && depth > 0 {
                    match c.b[c.p] {
                        b'\'' => {
                            c.p = skip_string(c.b, c.p).ok_or("unterminated string")?;
                        }
                        b'(' => {
                            depth += 1;
                            c.p += 1;
                        }
                        b')' => {
                            depth -= 1;
                            c.p += 1;
                        }
                        _ => c.p += 1,
                    }
                }
            }
        }
    }

    let pids = pids.ok_or("complex curve missing B_SPLINE_CURVE")?;
    let knots = match knots {
        Some(k) => k,
        None if is_quasi || is_uniform => uniform_knots(degree, pids.len(), is_quasi)?,
        None => return Err("complex curve missing knots".into()),
    };
    if knots.len() != pids.len() + degree + 1 {
        return Err("complex curve knot count mismatch".into());
    }
    if let Some(ws) = weights {
        if ws.len() != pids.len() {
            return Err("rational curve weight count mismatch".into());
        }
        let mut homogeneous = Vec::with_capacity(pids.len());
        for (pid, w) in pids.into_iter().zip(ws) {
            if w < 1e-12 {
                return Err("non-positive curve weight".into());
            }
            let p = read_point3(scan, pid, u.len)?;
            homogeneous.push([p[0] * w, p[1] * w, p[2] * w, w]);
        }
        Ok(Curve::RationalSpline { knots, homogeneous })
    } else {
        let mut points = Vec::with_capacity(pids.len());
        for pid in pids {
            points.push(read_point3(scan, pid, u.len)?);
        }
        Ok(Curve::Spline { knots, points })
    }
}

#[derive(Clone, Debug)]
enum RawPcurve {
    Line {
        origin: [f64; 2],
        dir: [f64; 2],
    },
    Circle {
        origin: [f64; 2],
        x: [f64; 2],
        y: [f64; 2],
        radius: f64,
    },
    Ellipse {
        origin: [f64; 2],
        x: [f64; 2],
        y: [f64; 2],
        r1: f64,
        r2: f64,
    },
    Spline {
        knots: Vec<f64>,
        points: Vec<[f64; 2]>,
    },
    RationalSpline {
        knots: Vec<f64>,
        homogeneous: Vec<[f64; 3]>,
    },
}

fn read_pcurve_entity(scan: &ScanTable<'_>, pcurve_id: u32) -> FastResult<(u32, RawPcurve)> {
    let mut c = Cur::new(scan.get(pcurve_id)?);
    if c.ident() != b"PCURVE" {
        return Err(format!("#{pcurve_id}: expected PCURVE"));
    }
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    let surf_id = c.ref_id()?;
    c.comma()?;
    let rep_id = c.ref_id()?;
    let curve_id = {
        let mut rc = Cur::new(scan.get(rep_id)?);
        if rc.ident() != b"DEFINITIONAL_REPRESENTATION" {
            return Err(format!("#{rep_id}: expected DEFINITIONAL_REPRESENTATION"));
        }
        rc.expect(b'(')?;
        rc.skip_val()?;
        rc.comma()?;
        let items = rc.ref_list()?;
        *items.first().ok_or("empty DEFINITIONAL_REPRESENTATION")?
    };
    let raw = read_curve2_raw(scan, curve_id, 0)?;
    Ok((surf_id, raw))
}

fn read_curve2_raw(scan: &ScanTable<'_>, id: u32, depth: usize) -> FastResult<RawPcurve> {
    if depth > 8 {
        return Err("2D curve nesting too deep".into());
    }
    let body = scan.get(id)?;
    if body.starts_with(b"(") {
        return read_complex_bspline_curve2(scan, body);
    }
    let mut c = Cur::new(body);
    let name = c.ident();
    c.expect(b'(')?;
    match name {
        b"LINE" => {
            c.skip_val()?;
            c.comma()?;
            let origin = read_point2(scan, c.ref_id()?)?;
            c.comma()?;
            let dir = read_vec2(scan, c.ref_id()?)?;
            Ok(RawPcurve::Line { origin, dir })
        }
        b"CIRCLE" => {
            c.skip_val()?;
            c.comma()?;
            let (origin, x, y) = read_placement2(scan, c.ref_id()?)?;
            c.comma()?;
            let radius = c.f64()?;
            Ok(RawPcurve::Circle {
                origin,
                x,
                y,
                radius,
            })
        }
        b"ELLIPSE" => {
            c.skip_val()?;
            c.comma()?;
            let (origin, x, y) = read_placement2(scan, c.ref_id()?)?;
            c.comma()?;
            let r1 = c.f64()?;
            c.comma()?;
            let r2 = c.f64()?;
            Ok(RawPcurve::Ellipse {
                origin,
                x,
                y,
                r1,
                r2,
            })
        }
        b"B_SPLINE_CURVE_WITH_KNOTS" => {
            c.skip_val()?;
            c.comma()?;
            let degree = c.usize_val()?;
            c.comma()?;
            let pids = c.ref_list()?;
            c.comma()?;
            c.skip_val()?;
            c.comma()?;
            c.skip_val()?;
            c.comma()?;
            c.skip_val()?;
            c.comma()?;
            let mults = c.usize_list()?;
            c.comma()?;
            let kvals = c.f64_list()?;
            let knots = expand_knots(&mults, &kvals)?;
            if knots.len() != pids.len() + degree + 1 {
                return Err(format!("#{id}: bad 2D spline knot count"));
            }
            let mut points = Vec::with_capacity(pids.len());
            for pid in pids {
                points.push(read_point2(scan, pid)?);
            }
            Ok(RawPcurve::Spline { knots, points })
        }
        b"BEZIER_CURVE" | b"QUASI_UNIFORM_CURVE" | b"UNIFORM_CURVE" => {
            c.skip_val()?;
            c.comma()?;
            let degree = c.usize_val()?;
            c.comma()?;
            let pids = c.ref_list()?;
            let mut points = Vec::with_capacity(pids.len());
            for pid in pids {
                points.push(read_point2(scan, pid)?);
            }
            let knots = uniform_knots(degree, points.len(), name != b"UNIFORM_CURVE")?;
            Ok(RawPcurve::Spline { knots, points })
        }
        b"POLYLINE" => {
            c.skip_val()?;
            c.comma()?;
            let pids = c.ref_list()?;
            if pids.len() < 2 {
                return Err("2D polyline too short".into());
            }
            let mut points = Vec::with_capacity(pids.len());
            for pid in pids {
                points.push(read_point2(scan, pid)?);
            }
            let n = points.len();
            let mut knots = Vec::with_capacity(n + 2);
            knots.push(0.0);
            for i in 0..n {
                knots.push(i as f64);
            }
            knots.push((n - 1) as f64);
            Ok(RawPcurve::Spline { knots, points })
        }
        b"TRIMMED_CURVE" => {
            c.skip_val()?;
            c.comma()?;
            let inner = c.ref_id()?;
            read_curve2_raw(scan, inner, depth + 1)
        }
        other => Err(format!(
            "#{id}: unsupported 2D curve {:?}",
            std::str::from_utf8(other)
        )),
    }
}

fn read_complex_bspline_curve2(scan: &ScanTable<'_>, body: &[u8]) -> FastResult<RawPcurve> {
    let mut c = Cur::new(body);
    c.expect(b'(')?;
    let mut degree = 0usize;
    let mut pids: Option<Vec<u32>> = None;
    let mut knots: Option<Vec<f64>> = None;
    let mut weights: Option<Vec<f64>> = None;
    let mut is_uniform = false;
    let mut is_quasi = false;

    while !c.eat(b')') {
        let name = c.ident();
        if name.is_empty() {
            return Err("malformed complex 2D curve".into());
        }
        c.expect(b'(')?;
        match name {
            b"B_SPLINE_CURVE" => {
                degree = c.usize_val()?;
                c.comma()?;
                pids = Some(c.ref_list()?);
                while !c.eat(b')') {
                    if c.eat(b',') {
                        c.skip_val()?;
                    } else {
                        return Err("bad 2D B_SPLINE_CURVE".into());
                    }
                }
            }
            b"B_SPLINE_CURVE_WITH_KNOTS" => {
                let mults = c.usize_list()?;
                c.comma()?;
                let kvals = c.f64_list()?;
                knots = Some(expand_knots(&mults, &kvals)?);
                while !c.eat(b')') {
                    if c.eat(b',') {
                        c.skip_val()?;
                    } else {
                        return Err("bad 2D B_SPLINE_CURVE_WITH_KNOTS".into());
                    }
                }
            }
            b"RATIONAL_B_SPLINE_CURVE" => {
                weights = Some(c.f64_list()?);
                c.expect(b')')?;
            }
            b"QUASI_UNIFORM_CURVE" | b"BEZIER_CURVE" => {
                is_quasi = true;
                c.expect(b')')?;
            }
            b"UNIFORM_CURVE" => {
                is_uniform = true;
                c.expect(b')')?;
            }
            _ => {
                let mut depth = 1usize;
                while c.p < c.b.len() && depth > 0 {
                    match c.b[c.p] {
                        b'\'' => {
                            c.p = skip_string(c.b, c.p).ok_or("unterminated string")?;
                        }
                        b'(' => {
                            depth += 1;
                            c.p += 1;
                        }
                        b')' => {
                            depth -= 1;
                            c.p += 1;
                        }
                        _ => c.p += 1,
                    }
                }
            }
        }
    }

    let pids = pids.ok_or("complex 2D curve missing B_SPLINE_CURVE")?;
    let knots = match knots {
        Some(k) => k,
        None if is_quasi || is_uniform => uniform_knots(degree, pids.len(), is_quasi)?,
        None => return Err("complex 2D curve missing knots".into()),
    };
    if knots.len() != pids.len() + degree + 1 {
        return Err("complex 2D curve knot count mismatch".into());
    }
    if let Some(ws) = weights {
        if ws.len() != pids.len() {
            return Err("complex 2D weight count mismatch".into());
        }
        let mut homogeneous = Vec::with_capacity(pids.len());
        for (pid, w) in pids.into_iter().zip(ws) {
            if w < 1e-12 {
                return Err("non-positive 2D weight".into());
            }
            let p = read_point2(scan, pid)?;
            homogeneous.push([p[0] * w, p[1] * w, w]);
        }
        Ok(RawPcurve::RationalSpline { knots, homogeneous })
    } else {
        let mut points = Vec::with_capacity(pids.len());
        for pid in pids {
            points.push(read_point2(scan, pid)?);
        }
        Ok(RawPcurve::Spline { knots, points })
    }
}

// --- Surface parsing ---

enum ParsedSurface {
    Direct {
        surface: Surface,
        // How STEP pcurve (u, v) maps to SolidCore surface (u, v):
        // u_sc = u_step * uv_scale[0], v_sc = v_step * uv_scale[1]
        uv_scale: [f64; 2],
        uv_alt_scale: Option<[f64; 2]>,
        periodic_u: Option<f64>,
        periodic_v: Option<f64>,
        reversed: bool,
    },
    LinearExtrusionSpline {
        u_knots: Vec<f64>,
        // Either non-rational or rational profile control points
        points: Option<Vec<[f64; 3]>>,
        homogeneous: Option<Vec<[f64; 4]>>,
        dir: [f64; 3],
    },
}

fn read_surface(
    scan: &ScanTable<'_>,
    id: u32,
    u: Units,
    depth: usize,
) -> FastResult<ParsedSurface> {
    if depth > 8 {
        return Err("surface nesting too deep".into());
    }
    let body = scan.get(id)?;
    if body.starts_with(b"(") {
        let surface = read_complex_bspline_surface(scan, body, u)?;
        return Ok(ParsedSurface::Direct {
            surface,
            uv_scale: [1.0, 1.0],
            uv_alt_scale: None,
            periodic_u: None,
            periodic_v: None,
            reversed: false,
        });
    }
    let mut c = Cur::new(body);
    let name = c.ident();
    c.expect(b'(')?;
    match name {
        b"PLANE" => {
            c.skip_val()?;
            c.comma()?;
            let f = read_placement3(scan, c.ref_id()?, u.len)?;
            Ok(ParsedSurface::Direct {
                surface: Surface::Plane {
                    origin: f.origin,
                    u_axis: f.x_axis,
                    v_axis: f.y_axis,
                },
                uv_scale: [u.len, u.len],
                uv_alt_scale: None,
                periodic_u: None,
                periodic_v: None,
                reversed: false,
            })
        }
        b"CYLINDRICAL_SURFACE" => {
            c.skip_val()?;
            c.comma()?;
            let frame = read_placement3(scan, c.ref_id()?, u.len)?;
            c.comma()?;
            let radius = c.f64()? * u.len;
            Ok(ParsedSurface::Direct {
                surface: Surface::Cylinder { frame, radius },
                uv_scale: [1.0, u.len],
                uv_alt_scale: None,
                periodic_u: Some(TAU),
                periodic_v: None,
                reversed: false,
            })
        }
        b"CONICAL_SURFACE" => {
            c.skip_val()?;
            c.comma()?;
            let frame = read_placement3(scan, c.ref_id()?, u.len)?;
            c.comma()?;
            let radius_at_origin = c.f64()? * u.len;
            c.comma()?;
            let half_angle = c.f64()? * u.ang;
            // ISO 10303-42 / OCCT parameterizes v either along z (scale = len) or along slant (scale = len * cos(alpha)).
            Ok(ParsedSurface::Direct {
                surface: Surface::Cone {
                    frame,
                    radius_at_origin,
                    half_angle,
                },
                uv_scale: [1.0, u.len * half_angle.cos()],
                uv_alt_scale: Some([1.0, u.len]),
                periodic_u: Some(TAU),
                periodic_v: None,
                reversed: false,
            })
        }
        b"SPHERICAL_SURFACE" => {
            c.skip_val()?;
            c.comma()?;
            let frame = read_placement3(scan, c.ref_id()?, u.len)?;
            c.comma()?;
            let radius = c.f64()? * u.len;
            Ok(ParsedSurface::Direct {
                surface: Surface::Sphere { frame, radius },
                uv_scale: [1.0, 1.0],
                uv_alt_scale: None,
                periodic_u: Some(TAU),
                periodic_v: None,
                reversed: false,
            })
        }
        b"TOROIDAL_SURFACE" => {
            c.skip_val()?;
            c.comma()?;
            let frame = read_placement3(scan, c.ref_id()?, u.len)?;
            c.comma()?;
            let major_radius = c.f64()? * u.len;
            c.comma()?;
            let minor_radius = c.f64()? * u.len;
            if !(major_radius > minor_radius && minor_radius > 0.0) {
                return Err("degenerate torus".into());
            }
            Ok(ParsedSurface::Direct {
                surface: Surface::Torus {
                    frame,
                    major_radius,
                    minor_radius,
                    tube_start: 0.0,
                },
                uv_scale: [1.0, 1.0],
                uv_alt_scale: None,
                periodic_u: Some(TAU),
                periodic_v: Some(TAU),
                reversed: false,
            })
        }
        b"B_SPLINE_SURFACE_WITH_KNOTS" => {
            c.skip_val()?;
            c.comma()?;
            let u_deg = c.usize_val()?;
            c.comma()?;
            let v_deg = c.usize_val()?;
            c.comma()?;
            c.expect(b'(')?;
            let mut rows = Vec::new();
            if !c.eat(b')') {
                loop {
                    rows.push(c.ref_list()?);
                    if c.eat(b',') {
                        continue;
                    }
                    c.expect(b')')?;
                    break;
                }
            }
            c.comma()?;
            c.skip_val()?; // surface_form
            c.comma()?;
            c.skip_val()?; // u_closed
            c.comma()?;
            c.skip_val()?; // v_closed
            c.comma()?;
            c.skip_val()?; // self_intersect
            c.comma()?;
            let u_mults = c.usize_list()?;
            c.comma()?;
            let v_mults = c.usize_list()?;
            c.comma()?;
            let u_kvals = c.f64_list()?;
            c.comma()?;
            let v_kvals = c.f64_list()?;
            let u_knots = expand_knots(&u_mults, &u_kvals)?;
            let v_knots = expand_knots(&v_mults, &v_kvals)?;
            let nu = rows.len();
            let nv = rows.first().map_or(0, Vec::len);
            if nu == 0
                || nv == 0
                || u_knots.len() != nu + u_deg + 1
                || v_knots.len() != nv + v_deg + 1
            {
                return Err(format!("#{id}: bad B-spline surface dimensions"));
            }
            let mut points = Vec::with_capacity(nu);
            for row in rows {
                if row.len() != nv {
                    return Err(format!("#{id}: ragged control net"));
                }
                let mut prow = Vec::with_capacity(nv);
                for pid in row {
                    prow.push(read_point3(scan, pid, u.len)?);
                }
                points.push(prow);
            }
            Ok(ParsedSurface::Direct {
                surface: Surface::Spline {
                    u_knots,
                    v_knots,
                    points,
                },
                uv_scale: [1.0, 1.0],
                uv_alt_scale: None,
                periodic_u: None,
                periodic_v: None,
                reversed: false,
            })
        }
        b"SURFACE_OF_LINEAR_EXTRUSION" => {
            c.skip_val()?;
            c.comma()?;
            let curve_id = c.ref_id()?;
            c.comma()?;
            let dir = read_vec3(scan, c.ref_id()?, u.len)?;
            let profile = read_curve3(scan, curve_id, u, 0)?;
            match profile {
                Curve::Circle { frame, radius } => {
                    let z = cross3(frame.x_axis, frame.y_axis);
                    let d_len = len3(dir);
                    if d_len <= 1e-15 {
                        return Err("zero extrusion vector".into());
                    }
                    let d_unit = scale3(dir, 1.0 / d_len);
                    let align = dot3(z, d_unit);
                    if align.abs() > 1.0 - 1e-7 {
                        if align > 0.0 {
                            Ok(ParsedSurface::Direct {
                                surface: Surface::Cylinder { frame, radius },
                                uv_scale: [1.0, d_len],
                                uv_alt_scale: None,
                                periodic_u: Some(TAU),
                                periodic_v: None,
                                reversed: false,
                            })
                        } else {
                            // Extrusion along -Z reverses the V axis and the normal.
                            Ok(ParsedSurface::Direct {
                                surface: Surface::Cylinder { frame, radius },
                                uv_scale: [1.0, -d_len],
                                uv_alt_scale: None,
                                periodic_u: Some(TAU),
                                periodic_v: None,
                                reversed: true,
                            })
                        }
                    } else {
                        // Oblique circular extrusion: build exact 4-arc rational spline profile
                        let (u_knots, homogeneous) = circle_to_rational_spline3(&frame, radius);
                        Ok(ParsedSurface::LinearExtrusionSpline {
                            u_knots,
                            points: None,
                            homogeneous: Some(homogeneous),
                            dir,
                        })
                    }
                }
                Curve::Spline { knots, points } => Ok(ParsedSurface::LinearExtrusionSpline {
                    u_knots: knots,
                    points: Some(points),
                    homogeneous: None,
                    dir,
                }),
                Curve::RationalSpline { knots, homogeneous } => {
                    Ok(ParsedSurface::LinearExtrusionSpline {
                        u_knots: knots,
                        points: None,
                        homogeneous: Some(homogeneous),
                        dir,
                    })
                }
                Curve::Line { start, end } => {
                    let u_axis = sub3(end, start);
                    Ok(ParsedSurface::Direct {
                        surface: Surface::Plane {
                            origin: start,
                            u_axis,
                            v_axis: dir,
                        },
                        uv_scale: [1.0, 1.0],
                        uv_alt_scale: None,
                        periodic_u: None,
                        periodic_v: None,
                        reversed: false,
                    })
                }
                _ => Err("unsupported extrusion profile".into()),
            }
        }
        b"RECTANGULAR_TRIMMED_SURFACE" => {
            c.skip_val()?;
            c.comma()?;
            let inner = c.ref_id()?;
            read_surface(scan, inner, u, depth + 1)
        }
        other => Err(format!(
            "#{id}: unsupported surface {:?}",
            std::str::from_utf8(other)
        )),
    }
}

fn read_complex_bspline_surface(
    scan: &ScanTable<'_>,
    body: &[u8],
    u: Units,
) -> FastResult<Surface> {
    let mut c = Cur::new(body);
    c.expect(b'(')?;
    let mut u_deg = 0usize;
    let mut v_deg = 0usize;
    let mut rows: Option<Vec<Vec<u32>>> = None;
    let mut u_knots: Option<Vec<f64>> = None;
    let mut v_knots: Option<Vec<f64>> = None;
    let mut weights: Option<Vec<Vec<f64>>> = None;
    let mut is_quasi = false;
    let mut is_uniform = false;

    while !c.eat(b')') {
        let name = c.ident();
        if name.is_empty() {
            return Err("malformed complex surface".into());
        }
        c.expect(b'(')?;
        match name {
            b"B_SPLINE_SURFACE" => {
                u_deg = c.usize_val()?;
                c.comma()?;
                v_deg = c.usize_val()?;
                c.comma()?;
                c.expect(b'(')?;
                let mut r = Vec::new();
                if !c.eat(b')') {
                    loop {
                        r.push(c.ref_list()?);
                        if c.eat(b',') {
                            continue;
                        }
                        c.expect(b')')?;
                        break;
                    }
                }
                rows = Some(r);
                while !c.eat(b')') {
                    if c.eat(b',') {
                        c.skip_val()?;
                    } else {
                        return Err("bad B_SPLINE_SURFACE part".into());
                    }
                }
            }
            b"B_SPLINE_SURFACE_WITH_KNOTS" => {
                let u_m = c.usize_list()?;
                c.comma()?;
                let v_m = c.usize_list()?;
                c.comma()?;
                let u_k = c.f64_list()?;
                c.comma()?;
                let v_k = c.f64_list()?;
                u_knots = Some(expand_knots(&u_m, &u_k)?);
                v_knots = Some(expand_knots(&v_m, &v_k)?);
                while !c.eat(b')') {
                    if c.eat(b',') {
                        c.skip_val()?;
                    } else {
                        return Err("bad B_SPLINE_SURFACE_WITH_KNOTS part".into());
                    }
                }
            }
            b"RATIONAL_B_SPLINE_SURFACE" => {
                c.expect(b'(')?;
                let mut wr = Vec::new();
                if !c.eat(b')') {
                    loop {
                        wr.push(c.f64_list()?);
                        if c.eat(b',') {
                            continue;
                        }
                        c.expect(b')')?;
                        break;
                    }
                }
                weights = Some(wr);
                c.expect(b')')?;
            }
            b"QUASI_UNIFORM_SURFACE" | b"BEZIER_SURFACE" => {
                is_quasi = true;
                c.expect(b')')?;
            }
            b"UNIFORM_SURFACE" => {
                is_uniform = true;
                c.expect(b')')?;
            }
            _ => {
                let mut depth = 1usize;
                while c.p < c.b.len() && depth > 0 {
                    match c.b[c.p] {
                        b'\'' => {
                            c.p = skip_string(c.b, c.p).ok_or("unterminated string")?;
                        }
                        b'(' => {
                            depth += 1;
                            c.p += 1;
                        }
                        b')' => {
                            depth -= 1;
                            c.p += 1;
                        }
                        _ => c.p += 1,
                    }
                }
            }
        }
    }

    let rows = rows.ok_or("complex surface missing B_SPLINE_SURFACE")?;
    let nu = rows.len();
    let nv = rows.first().map_or(0, Vec::len);
    if nu == 0 || nv == 0 {
        return Err("empty surface control net".into());
    }
    let u_knots = match u_knots {
        Some(k) => k,
        None if is_quasi || is_uniform => uniform_knots(u_deg, nu, is_quasi)?,
        None => return Err("complex surface missing u_knots".into()),
    };
    let v_knots = match v_knots {
        Some(k) => k,
        None if is_quasi || is_uniform => uniform_knots(v_deg, nv, is_quasi)?,
        None => return Err("complex surface missing v_knots".into()),
    };
    if u_knots.len() != nu + u_deg + 1 || v_knots.len() != nv + v_deg + 1 {
        return Err("complex surface knot mismatch".into());
    }
    if let Some(ws) = weights {
        if ws.len() != nu {
            return Err("surface weight rows mismatch".into());
        }
        let mut homogeneous = Vec::with_capacity(nu);
        for (row, wrow) in rows.into_iter().zip(ws) {
            if row.len() != nv || wrow.len() != nv {
                return Err("surface weight cols mismatch".into());
            }
            let mut hrow = Vec::with_capacity(nv);
            for (pid, w) in row.into_iter().zip(wrow) {
                if w < 1e-12 {
                    return Err("non-positive surface weight".into());
                }
                let p = read_point3(scan, pid, u.len)?;
                hrow.push([p[0] * w, p[1] * w, p[2] * w, w]);
            }
            homogeneous.push(hrow);
        }
        Ok(Surface::RationalSpline {
            u_knots,
            v_knots,
            homogeneous,
        })
    } else {
        let mut points = Vec::with_capacity(nu);
        for row in rows {
            if row.len() != nv {
                return Err("surface cols mismatch".into());
            }
            let mut prow = Vec::with_capacity(nv);
            for pid in row {
                prow.push(read_point3(scan, pid, u.len)?);
            }
            points.push(prow);
        }
        Ok(Surface::Spline {
            u_knots,
            v_knots,
            points,
        })
    }
}

fn circle_to_rational_spline3(frame: &Frame, r: f64) -> (Vec<f64>, Vec<[f64; 4]>) {
    // Each rational arc is circular. Short spans also keep the parameter
    // close to the angle used by STEP's UV curves on oblique extrusions.
    let pieces = 32;
    let delta = TAU / pieces as f64;
    let w = (0.5 * delta).cos();
    let mut knots = vec![0.0; 3];
    let mut ctrl = Vec::with_capacity(2 * pieces + 1);
    for i in 0..=2 * pieces {
        let angle = i as f64 * delta * 0.5;
        let weight = if i % 2 == 0 { 1. } else { w };
        let offset = add3(
            scale3(frame.x_axis, r * angle.cos()),
            scale3(frame.y_axis, r * angle.sin()),
        );
        let h = add3(scale3(frame.origin, weight), offset);
        ctrl.push([h[0], h[1], h[2], weight]);
        if i != 0 && i % 2 == 0 {
            knots.extend([angle, angle]);
        }
    }
    knots.push(TAU);
    (knots, ctrl)
}

// --- Edge interval computation ---

struct ParsedEdge {
    requires_kernel: bool,
    curve: Curve,
    interval: [f64; 2],
    vertices: [u32; 2], // indices into brep.vertices
    with_step: bool,
    // (surface_step_id, pcurve_step_id)
    pcurves: Vec<(u32, u32)>,
    sample_pts: [[f64; 3]; 5],
}

fn parse_edge(
    scan: &ScanTable<'_>,
    edge_step_id: u32,
    v_map: &HashMap<u32, u32>,
    vertices: &[Vertex],
    u: Units,
) -> FastResult<ParsedEdge> {
    let mut c = Cur::new(scan.get(edge_step_id)?);
    if c.ident() != b"EDGE_CURVE" {
        return Err(format!("#{edge_step_id}: expected EDGE_CURVE"));
    }
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    let v1_step = c.ref_id()?;
    c.comma()?;
    let v2_step = c.ref_id()?;
    c.comma()?;
    let geom_id = c.ref_id()?;
    c.comma()?;
    let same_sense = c.bool_val()?;

    let v1 = *v_map.get(&v1_step).ok_or("missing v1")?;
    let v2 = *v_map.get(&v2_step).ok_or("missing v2")?;
    let p1 = vertices[v1 as usize].point;
    let p2 = vertices[v2 as usize].point;

    // Collect associated PCURVE references if SURFACE_CURVE / SEAM_CURVE / etc.
    let mut pcurves = Vec::new();
    collect_pcurve_refs(scan, geom_id, &mut pcurves, 0)?;

    let curve = read_curve3(scan, geom_id, u, 0)?;
    let (t_start, t_end) = curve_interval(&curve, p1, p2, v1 == v2, same_sense)?;
    let (interval, verts, with_step) = if t_start <= t_end {
        ([t_start, t_end], [v1, v2], true)
    } else {
        ([t_end, t_start], [v2, v1], false)
    };
    if !(interval[1] > interval[0] + 1e-12) {
        return Err(format!("#{edge_step_id}: degenerate edge interval"));
    }

    let kcurve = solidcore_convert::curve(&curve).map_err(|e| e.to_string())?;
    let ceval = CurveEval::new(&kcurve).map_err(|e| e.to_string())?;
    let mut sample_pts = [[0.; 3]; 5];
    for (t, sample) in checkpoints(interval).into_iter().zip(&mut sample_pts) {
        let p = ceval.point(t).ok_or("invalid edge sample")?;
        *sample = [p.x, p.y, p.z];
    }
    let requires_kernel = dist3(sample_pts[0], vertices[verts[0] as usize].point)
        > MAX_BOUNDARY_GAP
        || dist3(sample_pts[4], vertices[verts[1] as usize].point) > MAX_BOUNDARY_GAP;
    Ok(ParsedEdge {
        requires_kernel,
        curve,
        interval,
        vertices: verts,
        with_step,
        pcurves,
        sample_pts,
    })
}

fn collect_pcurve_refs(
    scan: &ScanTable<'_>,
    geom_id: u32,
    out: &mut Vec<(u32, u32)>,
    depth: usize,
) -> FastResult<()> {
    if depth > 8 {
        return Ok(());
    }
    let body = scan.get(geom_id)?;
    if body.starts_with(b"(") {
        return Ok(());
    }
    let mut c = Cur::new(body);
    let name = c.ident();
    if !matches!(
        name,
        b"SURFACE_CURVE" | b"SEAM_CURVE" | b"INTERSECTION_CURVE" | b"BOUNDED_SURFACE_CURVE"
    ) {
        return Ok(());
    }
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    let inner = c.ref_id()?;
    c.comma()?;
    let assoc = c.ref_list()?;
    for aid in assoc {
        if let Ok(ab) = scan.get(aid) {
            let mut ac = Cur::new(ab);
            if ac.ident() == b"PCURVE" && ac.eat(b'(') {
                if ac.skip_val().is_ok() && ac.eat(b',') {
                    if let Ok(surf_id) = ac.ref_id() {
                        out.push((surf_id, aid));
                    }
                }
            }
        }
    }
    if out.is_empty() {
        collect_pcurve_refs(scan, inner, out, depth + 1)?;
    }
    Ok(())
}

fn curve_interval(
    curve: &Curve,
    p1: [f64; 3],
    p2: [f64; 3],
    same_vertex: bool,
    same_sense: bool,
) -> FastResult<(f64, f64)> {
    match curve {
        Curve::Line { start, end } => {
            let d = sub3(*end, *start);
            let dd = dot3(d, d);
            if dd <= 1e-24 {
                return Err("zero-length line".into());
            }
            let t1 = dot3(sub3(p1, *start), d) / dd;
            let t2 = dot3(sub3(p2, *start), d) / dd;
            Ok((t1, t2))
        }
        Curve::Circle { frame, .. } => {
            let angle = |p: [f64; 3]| -> f64 {
                let d = sub3(p, frame.origin);
                let mut a = dot3(d, frame.y_axis).atan2(dot3(d, frame.x_axis));
                if a.abs() < 1e-9 {
                    return 0.0;
                }
                if a < 0.0 {
                    a += TAU;
                }
                a
            };
            let a1 = angle(p1);
            if same_vertex || dist3(p1, p2) < 1e-7 {
                return if same_sense {
                    Ok((a1, a1 + TAU))
                } else {
                    Ok((a1 + TAU, a1))
                };
            }
            let mut a2 = angle(p2);
            if same_sense {
                while a2 <= a1 + 1e-9 {
                    a2 += TAU;
                }
            } else {
                while a2 >= a1 - 1e-9 {
                    a2 -= TAU;
                }
            }
            Ok((a1, a2))
        }
        Curve::Ellipse { frame, radii } => {
            let angle = |p: [f64; 3]| -> f64 {
                let d = sub3(p, frame.origin);
                let cx = dot3(d, frame.x_axis) / radii[0];
                let cy = dot3(d, frame.y_axis) / radii[1];
                let mut a = cy.atan2(cx);
                if a.abs() < 1e-9 {
                    return 0.0;
                }
                if a < 0.0 {
                    a += TAU;
                }
                a
            };
            let a1 = angle(p1);
            if same_vertex || dist3(p1, p2) < 1e-7 {
                return if same_sense {
                    Ok((a1, a1 + TAU))
                } else {
                    Ok((a1 + TAU, a1))
                };
            }
            let mut a2 = angle(p2);
            if same_sense {
                while a2 <= a1 + 1e-9 {
                    a2 += TAU;
                }
            } else {
                while a2 >= a1 - 1e-9 {
                    a2 -= TAU;
                }
            }
            Ok((a1, a2))
        }
        Curve::Spline { knots, points } => {
            let deg = knots
                .len()
                .checked_sub(points.len() + 1)
                .ok_or("bad spline")?;
            let k0 = knots[deg];
            let k1 = knots[points.len()];
            spline_curve_interval(curve, k0, k1, p1, p2, same_vertex, same_sense)
        }
        Curve::RationalSpline { knots, homogeneous } => {
            let deg = knots
                .len()
                .checked_sub(homogeneous.len() + 1)
                .ok_or("bad rational spline")?;
            let k0 = knots[deg];
            let k1 = knots[homogeneous.len()];
            spline_curve_interval(curve, k0, k1, p1, p2, same_vertex, same_sense)
        }
        Curve::Polyline { points } => {
            let k1 = (points.len().saturating_sub(1)) as f64;
            spline_curve_interval(curve, 0.0, k1, p1, p2, same_vertex, same_sense)
        }
        Curve::SurfaceIntersection { .. } => Err("surface intersection unsupported".into()),
    }
}

fn spline_curve_interval(
    curve: &Curve,
    k0: f64,
    k1: f64,
    p1: [f64; 3],
    p2: [f64; 3],
    same_vertex: bool,
    same_sense: bool,
) -> FastResult<(f64, f64)> {
    let kc = solidcore_convert::curve(curve).map_err(|e| e.to_string())?;
    let ce = CurveEval::new(&kc).map_err(|e| e.to_string())?;
    let e0 = ce.point(k0).ok_or("spline start eval")?;
    let e1 = ce.point(k1).ok_or("spline end eval")?;
    let e0 = [e0.x, e0.y, e0.z];
    let e1 = [e1.x, e1.y, e1.z];

    if same_vertex {
        return if same_sense {
            Ok((k0, k1))
        } else {
            Ok((k1, k0))
        };
    }

    let d_fwd = dist3(p1, e0).max(dist3(p2, e1));
    let d_rev = dist3(p1, e1).max(dist3(p2, e0));
    if d_fwd <= 1e-2 && d_fwd <= d_rev {
        return Ok((k0, k1));
    }
    if d_rev <= 1e-2 && d_rev < d_fwd {
        return Ok((k1, k0));
    }

    // Fallback: project p1 and p2 onto curve
    let project = |p| {
        if dist3(p, e0) < 1e-6 {
            Ok(k0)
        } else if dist3(p, e1) < 1e-6 {
            Ok(k1)
        } else {
            project_point_on_curve(&ce, k0, k1, p)
        }
    };
    let t1 = project(p1)?;
    let t2 = project(p2)?;
    Ok((t1, t2))
}

fn project_point_on_curve(ce: &CurveEval, k0: f64, k1: f64, target: [f64; 3]) -> FastResult<f64> {
    let samples = 64usize;
    let mut best_t = k0;
    let mut best_d2 = f64::INFINITY;
    for i in 0..=samples {
        let t = k0 + (k1 - k0) * (i as f64 / samples as f64);
        if let Some(p) = ce.point(t) {
            let d2 =
                (p.x - target[0]).powi(2) + (p.y - target[1]).powi(2) + (p.z - target[2]).powi(2);
            if d2 < best_d2 {
                best_d2 = d2;
                best_t = t;
            }
        }
    }
    // Golden-section / Newton polish
    let mut lo = (best_t - (k1 - k0) / samples as f64).max(k0);
    let mut hi = (best_t + (k1 - k0) / samples as f64).min(k1);
    for _ in 0..40 {
        let m1 = lo + (hi - lo) * 0.38196601125;
        let m2 = lo + (hi - lo) * 0.61803398875;
        let d1 = ce
            .point(m1)
            .map_or(f64::INFINITY, |p| dist3([p.x, p.y, p.z], target));
        let d2 = ce
            .point(m2)
            .map_or(f64::INFINITY, |p| dist3([p.x, p.y, p.z], target));
        if d1 < d2 {
            hi = m2;
        } else {
            lo = m1;
        }
    }
    Ok(0.5 * (lo + hi))
}

// --- 2D Pcurve conversion & alignment ---

fn scale_curve2(c: &Curve2, s: [f64; 2]) -> Curve2 {
    if (s[0] - 1.0).abs() < 1e-15 && (s[1] - 1.0).abs() < 1e-15 {
        return c.clone();
    }
    match c {
        Curve2::Spline { knots, points } => Curve2::Spline {
            knots: knots.clone(),
            points: points.iter().map(|p| [p[0] * s[0], p[1] * s[1]]).collect(),
        },
        Curve2::RationalSpline { knots, homogeneous } => Curve2::RationalSpline {
            knots: knots.clone(),
            homogeneous: homogeneous
                .iter()
                .map(|h| [h[0] * s[0], h[1] * s[1], h[2]])
                .collect(),
        },
    }
}

// Use the authored parameterization on the portion of a curve used by this edge.
// STEP endpoints are rounded independently. Snap tiny endpoint differences before
// restricting the knot vector, then put the resulting curve on the edge interval.
fn trim_curve2(c: &Curve2, interval: [f64; 2], periodic: bool) -> Option<Curve2> {
    let [lo, hi] = c.interval()?;
    let [t0, t1] = interval;
    if lo == t0 && hi == t1 {
        return Some(c.clone());
    }
    let shift = if periodic {
        ((lo + hi - t0 - t1) / (2.0 * TAU)).round() * TAU
    } else {
        0.0
    };
    let a = t0 + shift;
    let b = t1 + shift;
    let eps = 1e-7 * (hi - lo).max(1.0);
    if a < lo - eps || b > hi + eps || hi <= lo {
        return None;
    }
    let a = if a - lo < eps { lo } else { a };
    let b = if hi - b < eps { hi } else { b };
    if a >= b {
        return None;
    }
    let clipped = if lo == a && hi == b {
        c.clone()
    } else {
        let (knots, ctrl): (&[f64], Vec<_>) = match c {
            Curve2::Spline { knots, points } => {
                (knots, points.iter().map(|&[x, y]| [x, y, 0., 1.]).collect())
            }
            Curve2::RationalSpline { knots, homogeneous } => (
                knots,
                homogeneous.iter().map(|&[x, y, w]| [x, y, 0., w]).collect(),
            ),
        };
        let degree = knots.len().checked_sub(ctrl.len() + 1)?;
        let (knots, ctrl) =
            solidcore_nurbs::parameter_line::restrict_row(degree, knots, &ctrl, [a, b]).ok()?;
        match c {
            Curve2::Spline { .. } => Curve2::Spline {
                knots,
                points: ctrl.iter().map(|&[x, y, _, _]| [x, y]).collect(),
            },
            Curve2::RationalSpline { .. } => Curve2::RationalSpline {
                knots,
                homogeneous: ctrl.iter().map(|&[x, y, _, w]| [x, y, w]).collect(),
            },
        }
    };
    if t0 == a && t1 == b {
        Some(clipped)
    } else {
        remap_curve2(&clipped, t0, t1, false).ok()
    }
}

fn remap_curve2(c: &Curve2, t0: f64, t1: f64, reverse: bool) -> FastResult<Curve2> {
    let [k0, k1] = c.interval().ok_or("bad curve2 interval")?;
    let span = k1 - k0;
    if span <= 1e-15 {
        return Err("zero curve2 span".into());
    }
    let scale = (t1 - t0) / span;
    let remap = |knots: &[f64]| {
        let map = |k: f64| {
            if k == k0 {
                if reverse { t1 } else { t0 }
            } else if k == k1 {
                if reverse { t0 } else { t1 }
            } else if reverse {
                t0 + (k1 - k) * scale
            } else {
                t0 + (k - k0) * scale
            }
        };
        let mut out: Vec<_> = knots.iter().copied().map(map).collect();
        if reverse {
            out.reverse();
        }
        out
    };
    let mut out = c.clone();
    match &mut out {
        Curve2::Spline { knots, points } => {
            *knots = remap(knots);
            if reverse {
                points.reverse();
            }
        }
        Curve2::RationalSpline { knots, homogeneous } => {
            *knots = remap(knots);
            if reverse {
                homogeneous.reverse();
            }
        }
    }
    Ok(out)
}

fn eval_curve2(c: &Curve2, t: f64) -> Option<[f64; 2]> {
    let ev = solidcore_convert::curve2(c).evaluator()?;
    ev.eval(t)
}

// Opposite directions on a full circle agree at both ends and the midpoint.
fn checkpoints([a, b]: [f64; 2]) -> [f64; 5] {
    [a, a + (b - a) * 0.25, (a + b) * 0.5, a + (b - a) * 0.75, b]
}

fn check_pcurve_error(
    se: &SurfaceEval,
    pc: &Curve2,
    interval: [f64; 2],
    samples: &[[f64; 3]; 5],
) -> Option<f64> {
    let ev = solidcore_convert::curve2(pc).evaluator()?;
    let ts = checkpoints(interval);
    let mut max_err = 0.0f64;
    for (t, want) in ts.into_iter().zip(samples) {
        let uv = ev.eval(t)?;
        let p = se.point([uv[0], uv[1]])?;
        let d = dist3([p.x, p.y, p.z], *want);
        if !d.is_finite() {
            return None;
        }
        max_err = max_err.max(d);
    }
    Some(max_err)
}

fn conic2_to_rational_spline(
    origin: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
    r1: f64,
    r2: f64,
    a0: f64,
    a1: f64,
    t0: f64,
    t1: f64,
) -> Curve2 {
    let sweep = a1 - a0;
    let n_arcs = ((sweep.abs() / (PI / 12.)).ceil() as usize).clamp(1, 64);
    let da = sweep / n_arcs as f64;
    let w = (0.5 * da).cos();
    let pt = |a: f64| -> [f64; 2] {
        let c = a.cos() * r1;
        let s = a.sin() * r2;
        [
            origin[0] + c * x[0] + s * y[0],
            origin[1] + c * x[1] + s * y[1],
        ]
    };
    let tan_v = |a: f64| -> [f64; 2] {
        let c = -a.sin() * r1;
        let s = a.cos() * r2;
        [c * x[0] + s * y[0], c * x[1] + s * y[1]]
    };
    let mut knots = vec![t0, t0, t0];
    let p_start = pt(a0);
    let mut homogeneous = vec![[p_start[0], p_start[1], 1.0]];
    for i in 0..n_arcs {
        let aa = a0 + da * i as f64;
        let ab = a0 + da * (i + 1) as f64;
        let pa = pt(aa);
        let pb = pt(ab);
        let ta = tan_v(aa);
        let tb = tan_v(ab);
        // Intersect tangent lines pa + s*ta = pb + u*tb
        let det = ta[0] * (-tb[1]) - ta[1] * (-tb[0]);
        let mid = if det.abs() > 1e-12 {
            let rhs = [pb[0] - pa[0], pb[1] - pa[1]];
            let s = (rhs[0] * (-tb[1]) - rhs[1] * (-tb[0])) / det;
            [pa[0] + s * ta[0], pa[1] + s * ta[1]]
        } else {
            [0.5 * (pa[0] + pb[0]), 0.5 * (pa[1] + pb[1])]
        };
        homogeneous.push([mid[0] * w, mid[1] * w, w]);
        homogeneous.push([pb[0], pb[1], 1.0]);
        let tk = if i + 1 == n_arcs {
            t1
        } else {
            t0 + (t1 - t0) * ((i + 1) as f64 / n_arcs as f64)
        };
        knots.push(tk);
        knots.push(tk);
    }
    knots.push(t1);
    Curve2::RationalSpline { knots, homogeneous }
}

fn convert_raw_pcurve(
    raw: &RawPcurve,
    se: &SurfaceEval,
    uv_scale: [f64; 2],
    uv_alt_scale: Option<[f64; 2]>,
    edge: &ParsedEdge,
) -> FastResult<(Curve2, f64)> {
    let [t0, t1] = edge.interval;
    let scales: Vec<[f64; 2]> = match uv_alt_scale {
        Some(alt) => vec![uv_scale, alt],
        None => vec![uv_scale],
    };

    let mut best: Option<(Curve2, f64)> = None;
    let consider = |best: &mut Option<(Curve2, f64)>, cand: Curve2| {
        if let Some(err) = check_pcurve_error(se, &cand, [t0, t1], &edge.sample_pts) {
            if best.as_ref().is_none_or(|&(_, b)| err < b) {
                *best = Some((cand, err));
            }
        }
    };

    match raw {
        RawPcurve::Line { origin, dir } => {
            for s in &scales {
                // Direct parameter t: origin + t * dir
                let p0 = [
                    (origin[0] + t0 * dir[0]) * s[0],
                    (origin[1] + t0 * dir[1]) * s[1],
                ];
                let p1 = [
                    (origin[0] + t1 * dir[0]) * s[0],
                    (origin[1] + t1 * dir[1]) * s[1],
                ];
                consider(
                    &mut best,
                    Curve2::Spline {
                        knots: vec![t0, t0, t1, t1],
                        points: vec![p0, p1],
                    },
                );
                // Also try negated parameter if edge was reversed relative to STEP curve
                let p0r = [
                    (origin[0] - t0 * dir[0]) * s[0],
                    (origin[1] - t0 * dir[1]) * s[1],
                ];
                let p1r = [
                    (origin[0] - t1 * dir[0]) * s[0],
                    (origin[1] - t1 * dir[1]) * s[1],
                ];
                consider(
                    &mut best,
                    Curve2::Spline {
                        knots: vec![t0, t0, t1, t1],
                        points: vec![p0r, p1r],
                    },
                );
                // Also try [0, 1] -> [t0, t1] (sometimes pcurve line is parameterized [0, L])
                if best.as_ref().is_none_or(|&(_, b)| b > 1e-2) {
                    // Project edge start & end onto the 2D line via surface eval or 1D search
                    if let Some((sa, sb)) =
                        fit_line_pcurve_params(se, *origin, *dir, *s, &edge.sample_pts)
                    {
                        let qa = [
                            (origin[0] + sa * dir[0]) * s[0],
                            (origin[1] + sa * dir[1]) * s[1],
                        ];
                        let qb = [
                            (origin[0] + sb * dir[0]) * s[0],
                            (origin[1] + sb * dir[1]) * s[1],
                        ];
                        consider(
                            &mut best,
                            Curve2::Spline {
                                knots: vec![t0, t0, t1, t1],
                                points: vec![qa, qb],
                            },
                        );
                    }
                }
            }
        }
        RawPcurve::Spline { knots, points } => {
            let base = Curve2::Spline {
                knots: knots.clone(),
                points: points.clone(),
            };
            for s in &scales {
                let scaled = scale_curve2(&base, *s);
                if let Some(part) = trim_curve2(
                    &scaled,
                    edge.interval,
                    matches!(&edge.curve, Curve::Circle { .. } | Curve::Ellipse { .. }),
                ) {
                    consider(&mut best, part);
                }
                if best.as_ref().is_some_and(|b| b.1 < 1e-4) {
                    break;
                }
                if let Ok(c_fwd) = remap_curve2(&scaled, t0, t1, false) {
                    consider(&mut best, c_fwd);
                }
                if best.as_ref().is_none_or(|&(_, b)| b > 1e-3) {
                    if let Ok(c_rev) = remap_curve2(&scaled, t0, t1, true) {
                        consider(&mut best, c_rev);
                    }
                }
            }
        }
        RawPcurve::RationalSpline { knots, homogeneous } => {
            let base = Curve2::RationalSpline {
                knots: knots.clone(),
                homogeneous: homogeneous.clone(),
            };
            for s in &scales {
                let scaled = scale_curve2(&base, *s);
                if let Some(part) = trim_curve2(
                    &scaled,
                    edge.interval,
                    matches!(&edge.curve, Curve::Circle { .. } | Curve::Ellipse { .. }),
                ) {
                    consider(&mut best, part);
                }
                if best.as_ref().is_some_and(|b| b.1 < 1e-4) {
                    break;
                }
                if let Ok(c_fwd) = remap_curve2(&scaled, t0, t1, false) {
                    consider(&mut best, c_fwd);
                }
                if best.as_ref().is_none_or(|&(_, b)| b > 1e-3) {
                    if let Ok(c_rev) = remap_curve2(&scaled, t0, t1, true) {
                        consider(&mut best, c_rev);
                    }
                }
            }
        }
        RawPcurve::Circle {
            origin,
            x,
            y,
            radius,
        } => {
            for s in &scales {
                let o = [origin[0] * s[0], origin[1] * s[1]];
                let xs = [x[0] * s[0], x[1] * s[1]];
                let ys = [y[0] * s[0], y[1] * s[1]];
                consider(
                    &mut best,
                    conic2_to_rational_spline(o, xs, ys, *radius, *radius, t0, t1, t0, t1),
                );
                if best.as_ref().is_none_or(|&(_, b)| b > 1e-3) {
                    consider(
                        &mut best,
                        conic2_to_rational_spline(o, xs, ys, *radius, *radius, -t0, -t1, t0, t1),
                    );
                }
            }
        }
        RawPcurve::Ellipse {
            origin,
            x,
            y,
            r1,
            r2,
        } => {
            for s in &scales {
                let o = [origin[0] * s[0], origin[1] * s[1]];
                let xs = [x[0] * s[0], x[1] * s[1]];
                let ys = [y[0] * s[0], y[1] * s[1]];
                consider(
                    &mut best,
                    conic2_to_rational_spline(o, xs, ys, *r1, *r2, t0, t1, t0, t1),
                );
                if best.as_ref().is_none_or(|&(_, b)| b > 1e-3) {
                    consider(
                        &mut best,
                        conic2_to_rational_spline(o, xs, ys, *r1, *r2, -t0, -t1, t0, t1),
                    );
                }
            }
        }
    }

    best.ok_or_else(|| "could not evaluate pcurve".into())
}

fn fit_line_pcurve_params(
    se: &SurfaceEval,
    origin: [f64; 2],
    dir: [f64; 2],
    scale: [f64; 2],
    samples: &[[f64; 3]; 5],
) -> Option<(f64, f64)> {
    // Project start and end points onto the surface and then onto the 2D line.
    let p0 = solidcore::Vec3::new(samples[0][0], samples[0][1], samples[0][2]);
    let p1 = solidcore::Vec3::new(samples[4][0], samples[4][1], samples[4][2]);
    let uv0 = se.project(p0, None, f64::INFINITY)?;
    let uv1 = se.project(p1, None, f64::INFINITY)?;
    let dd = dir[0] * dir[0] + dir[1] * dir[1];
    if dd <= 1e-20 || scale[0].abs() <= 1e-15 || scale[1].abs() <= 1e-15 {
        return None;
    }
    let u0 = uv0[0] / scale[0];
    let v0 = uv0[1] / scale[1];
    let u1 = uv1[0] / scale[0];
    let v1 = uv1[1] / scale[1];
    let sa = ((u0 - origin[0]) * dir[0] + (v0 - origin[1]) * dir[1]) / dd;
    let sb = ((u1 - origin[0]) * dir[0] + (v1 - origin[1]) * dir[1]) / dd;
    Some((sa, sb))
}

/// Exact analytical pcurve projection onto a Plane (handles pcurve-less planar STEP files too!).
fn plane_exact_pcurve(
    origin: [f64; 3],
    u_axis: [f64; 3],
    v_axis: [f64; 3],
    edge: &ParsedEdge,
) -> Option<Curve2> {
    let uu = dot3(u_axis, u_axis);
    let vv = dot3(v_axis, v_axis);
    if uu <= 1e-20 || vv <= 1e-20 {
        return None;
    }
    let proj = |p: [f64; 3]| -> [f64; 2] {
        let d = sub3(p, origin);
        [dot3(d, u_axis) / uu, dot3(d, v_axis) / vv]
    };
    let [t0, t1] = edge.interval;
    match &edge.curve {
        Curve::Line { start, end } => {
            let d = sub3(*end, *start);
            let p0 = add3(*start, scale3(d, t0));
            let p1 = add3(*start, scale3(d, t1));
            Some(Curve2::Spline {
                knots: vec![t0, t0, t1, t1],
                points: vec![proj(p0), proj(p1)],
            })
        }
        Curve::Circle { frame, radius } => {
            let o = proj(frame.origin);
            let x = [
                dot3(frame.x_axis, u_axis) / uu,
                dot3(frame.x_axis, v_axis) / vv,
            ];
            let y = [
                dot3(frame.y_axis, u_axis) / uu,
                dot3(frame.y_axis, v_axis) / vv,
            ];
            Some(conic2_to_rational_spline(
                o, x, y, *radius, *radius, t0, t1, t0, t1,
            ))
        }
        Curve::Ellipse { frame, radii } => {
            let o = proj(frame.origin);
            let x = [
                dot3(frame.x_axis, u_axis) / uu,
                dot3(frame.x_axis, v_axis) / vv,
            ];
            let y = [
                dot3(frame.y_axis, u_axis) / uu,
                dot3(frame.y_axis, v_axis) / vv,
            ];
            Some(conic2_to_rational_spline(
                o, x, y, radii[0], radii[1], t0, t1, t0, t1,
            ))
        }
        Curve::Spline { knots, points } => {
            let pts2: Vec<[f64; 2]> = points.iter().map(|&p| proj(p)).collect();
            let base = Curve2::Spline {
                knots: knots.clone(),
                points: pts2,
            };
            trim_curve2(&base, edge.interval, false)
        }
        Curve::RationalSpline { knots, homogeneous } => {
            let h2: Vec<[f64; 3]> = homogeneous
                .iter()
                .map(|&h| {
                    let w = h[3];
                    let p = proj([h[0] / w, h[1] / w, h[2] / w]);
                    [p[0] * w, p[1] * w, w]
                })
                .collect();
            let base = Curve2::RationalSpline {
                knots: knots.clone(),
                homogeneous: h2,
            };
            trim_curve2(&base, edge.interval, false)
        }
        _ => None,
    }
}

// --- Face parsing ---

struct RawLoop {
    edges: Vec<(u32, bool)>, // (edge_idx, forward_in_loop)
    vertex: Option<u32>,
    is_outer: bool,
}

struct BuiltFace {
    face: Face,
    forward: bool,
    edge_gaps: Vec<(u32, f64)>,
    vertex_tolerances: Vec<(u32, f64)>,
}

// A circular rim and a straight generator are lines in a cylinder's UV plane.
// Unwrap through intermediate samples so a full turn cannot collapse to zero.
fn cylinder_pcurves(frame: &Frame, edge: &ParsedEdge) -> Vec<Curve2> {
    if !matches!(edge.curve, Curve::Circle { .. } | Curve::Line { .. }) {
        return Vec::new();
    }
    let axis = cross3(frame.x_axis, frame.y_axis);
    let mut uv = edge.sample_pts.map(|p| {
        let d = sub3(p, frame.origin);
        [
            dot3(d, frame.y_axis).atan2(dot3(d, frame.x_axis)),
            dot3(d, axis),
        ]
    });
    if uv[0][0] < -1e-10 {
        uv[0][0] += TAU;
    }
    for i in 1..uv.len() {
        uv[i][0] += TAU * ((uv[i - 1][0] - uv[i][0]) / TAU).round();
    }
    let [a, b] = edge.interval;
    let line = |shift| Curve2::Spline {
        knots: vec![a, a, b, b],
        points: vec![[uv[0][0] + shift, uv[0][1]], [uv[4][0] + shift, uv[4][1]]],
    };
    if matches!(edge.curve, Curve::Line { .. }) {
        vec![line(0.), line(TAU), line(-TAU)]
    } else {
        vec![line(if uv[4][0] < -1e-10 { TAU } else { 0. })]
    }
}

fn build_face(
    scan: &ScanTable<'_>,
    face_step_id: u32,
    e_map: &HashMap<u32, u32>,
    v_map: &HashMap<u32, u32>,
    edges: &[ParsedEdge],
    u: Units,
) -> FastResult<BuiltFace> {
    let mut c = Cur::new(scan.get(face_step_id)?);
    let fname = c.ident();
    if fname != b"ADVANCED_FACE" && fname != b"FACE_SURFACE" {
        return Err(format!("#{face_step_id}: unsupported face type"));
    }
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    let bound_ids = c.ref_list()?;
    c.comma()?;
    let surf_id = c.ref_id()?;
    c.comma()?;
    let same_sense = c.bool_val()?;

    let mut raw_loops = Vec::with_capacity(bound_ids.len());
    for bid in bound_ids {
        let mut bc = Cur::new(scan.get(bid)?);
        let bname = bc.ident();
        let is_outer = bname == b"FACE_OUTER_BOUND";
        if bname != b"FACE_BOUND" && !is_outer {
            return Err(format!("#{bid}: unsupported bound"));
        }
        bc.expect(b'(')?;
        bc.skip_val()?;
        bc.comma()?;
        let loop_id = bc.ref_id()?;
        bc.comma()?;
        let bound_ori = bc.bool_val()?;

        let mut lc = Cur::new(scan.get(loop_id)?);
        let lname = lc.ident();
        lc.expect(b'(')?;
        lc.skip_val()?;
        lc.comma()?;
        if lname == b"EDGE_LOOP" {
            let oe_ids = lc.ref_list()?;
            let mut loop_edges = Vec::with_capacity(oe_ids.len());
            for oe_id in oe_ids {
                let mut oec = Cur::new(scan.get(oe_id)?);
                let oename = oec.ident();
                if oename != b"ORIENTED_EDGE" && oename != b"SEAM_EDGE" {
                    return Err(format!("#{oe_id}: expected ORIENTED_EDGE"));
                }
                oec.expect(b'(')?;
                oec.skip_val()?;
                oec.comma()?;
                oec.skip_val()?;
                oec.comma()?;
                oec.skip_val()?;
                oec.comma()?;
                let ec_id = oec.ref_id()?;
                oec.comma()?;
                let oe_ori = oec.bool_val()?;
                let eidx = *e_map.get(&ec_id).ok_or("missing edge index")?;
                let edge_fwd = oe_ori == edges[eidx as usize].with_step;
                loop_edges.push((eidx, edge_fwd));
            }
            if loop_edges.is_empty() {
                return Err("empty edge loop".into());
            }
            for (&(this, fwd), &(next, nfwd)) in
                loop_edges.iter().zip(loop_edges.iter().cycle().skip(1))
            {
                if edges[this as usize].vertices[usize::from(fwd)]
                    != edges[next as usize].vertices[usize::from(!nfwd)]
                {
                    return Err("open boundary".into());
                }
            }
            if !bound_ori {
                loop_edges.reverse();
                for (_, fwd) in &mut loop_edges {
                    *fwd = !*fwd;
                }
            }
            if !loop_edges.is_empty() {
                raw_loops.push(RawLoop {
                    edges: loop_edges,
                    vertex: None,
                    is_outer,
                });
            }
        } else if lname == b"VERTEX_LOOP" {
            let v_step = lc.ref_id()?;
            let vidx = *v_map.get(&v_step).ok_or("missing vertex loop vertex")?;
            raw_loops.push(RawLoop {
                edges: Vec::new(),
                vertex: Some(vidx),
                is_outer: false,
            });
        } else {
            return Err(format!("#{loop_id}: unsupported loop type"));
        }
    }

    if !raw_loops.iter().any(|l| !l.edges.is_empty()) {
        return Err(format!("#{face_step_id}: face has no edge loop"));
    }

    // Parse surface (finalizing linear extrusion once we inspect v bounds)
    let parsed_surf = read_surface(scan, surf_id, u, 0)?;

    let (surface, uv_scale, uv_alt_scale, periodic_u, periodic_v, reversed) = match parsed_surf {
        ParsedSurface::Direct {
            surface,
            uv_scale,
            uv_alt_scale,
            periodic_u,
            periodic_v,
            reversed,
        } => (
            surface,
            uv_scale,
            uv_alt_scale,
            periodic_u,
            periodic_v,
            reversed,
        ),
        ParsedSurface::LinearExtrusionSpline {
            u_knots,
            points,
            homogeneous,
            dir,
        } => {
            // Find v bounds from all edge sample points projected along dir relative to profile origin
            let d2 = dot3(dir, dir);
            if d2 <= 1e-20 {
                return Err("zero extrusion vector".into());
            }
            // Also read pcurve v coordinates directly for exact span!
            let mut v_min = f64::INFINITY;
            let mut v_max = f64::NEG_INFINITY;
            for rl in &raw_loops {
                for &(eidx, _) in &rl.edges {
                    let pe = &edges[eidx as usize];
                    for &(sid, pcid) in &pe.pcurves {
                        if sid == surf_id {
                            if let Ok((_, raw_pc)) = read_pcurve_entity(scan, pcid) {
                                collect_raw_v_bounds(&raw_pc, pe.interval, &mut v_min, &mut v_max);
                            }
                        }
                    }
                }
            }
            if !(v_min.is_finite() && v_max.is_finite() && v_max > v_min) {
                return Err(format!(
                    "#{face_step_id}: could not determine extrusion v span"
                ));
            }
            let pad = (v_max - v_min).max(1.0) * 0.05;
            let va = v_min - pad;
            let vb = v_max + pad;
            let v_knots = vec![va, va, vb, vb];
            let surface = if let Some(pts) = points {
                let net: Vec<Vec<[f64; 3]>> = pts
                    .into_iter()
                    .map(|p| vec![add3(p, scale3(dir, va)), add3(p, scale3(dir, vb))])
                    .collect();
                Surface::Spline {
                    u_knots,
                    v_knots,
                    points: net,
                }
            } else {
                let hom = homogeneous.ok_or("missing extrusion profile")?;
                let net: Vec<Vec<[f64; 4]>> = hom
                    .into_iter()
                    .map(|h| {
                        let w = h[3];
                        let p = [h[0] / w, h[1] / w, h[2] / w];
                        let pa = add3(p, scale3(dir, va));
                        let pb = add3(p, scale3(dir, vb));
                        vec![
                            [pa[0] * w, pa[1] * w, pa[2] * w, w],
                            [pb[0] * w, pb[1] * w, pb[2] * w, w],
                        ]
                    })
                    .collect();
                Surface::RationalSpline {
                    u_knots,
                    v_knots,
                    homogeneous: net,
                }
            };
            (surface, [1.0, 1.0], None, None, None, false)
        }
    };

    let sense = same_sense != reversed;
    // Store loops relative to surface's natural normal
    if !sense {
        for rl in &mut raw_loops {
            if !rl.edges.is_empty() {
                rl.edges.reverse();
                for (_, fwd) in &mut rl.edges {
                    *fwd = !*fwd;
                }
            }
        }
    }

    let ksurf = solidcore_convert::surface(&surface).map_err(|e| e.to_string())?;
    let se = SurfaceEval::new(&ksurf).map_err(|e| e.to_string())?;

    let mut edge_gaps = Vec::new();
    let mut built_loops: Vec<(Loop, f64, bool)> = Vec::with_capacity(raw_loops.len());
    let mut dom_u = [f64::INFINITY, f64::NEG_INFINITY];
    let mut dom_v = [f64::INFINITY, f64::NEG_INFINITY];

    for rl in raw_loops {
        if let Some(v) = rl.vertex {
            built_loops.push((Loop::Vertex { vertex: v }, 0.0, false));
            continue;
        }
        // Resolve candidate Curve2(s) for each edge in this loop
        let mut cands: Vec<Vec<(Curve2, f64)>> = Vec::with_capacity(rl.edges.len());
        for &(eidx, _fwd) in &rl.edges {
            let pe = &edges[eidx as usize];
            if pe.requires_kernel {
                return Err(format!("face #{face_step_id}: vertex outside tolerance"));
            }
            // Longitude is ambiguous at a pole. Let SolidCore unwrap both sides
            // together instead of independently selecting a side of the seam.
            if matches!(surface, Surface::Sphere { .. })
                && pe.pcurves.iter().filter(|(s, _)| *s == surf_id).count() > 1
            {
                return Err("spherical seam".into());
            }
            let mut list: Vec<(Curve2, f64)> = Vec::new();

            // 1. Try STEP PCURVEs matching this face's surface entity
            for &(sid, pcid) in &pe.pcurves {
                if sid == surf_id {
                    let (_, raw) = read_pcurve_entity(scan, pcid)?;
                    if let Ok((c2, err)) = convert_raw_pcurve(&raw, &se, uv_scale, uv_alt_scale, pe)
                    {
                        if err <= MAX_BOUNDARY_GAP {
                            list.push((c2, err));
                        }
                    }
                }
            }

            // Some assembly exporters omit PCURVEs on elementary surfaces.
            if list.is_empty() {
                let projected = match &surface {
                    Surface::Plane {
                        origin,
                        u_axis,
                        v_axis,
                    } => plane_exact_pcurve(*origin, *u_axis, *v_axis, pe)
                        .into_iter()
                        .collect(),
                    Surface::Cylinder { frame, .. } => cylinder_pcurves(frame, pe),
                    _ => Vec::new(),
                };
                for c2 in projected {
                    if let Some(err) = check_pcurve_error(&se, &c2, pe.interval, &pe.sample_pts)
                        && err <= MAX_BOUNDARY_GAP
                    {
                        list.push((c2, err));
                    }
                }
            }

            if list.is_empty() {
                return Err(format!(
                    "face #{face_step_id}: no valid pcurve for edge idx {eidx}"
                ));
            }
            cands.push(list);
        }

        // Seam edges have two distinct uses in the same parameter space.
        let chosen = choose_loop_pcurves(&rl.edges, &cands, edges, periodic_u, periodic_v)?;

        let mut oriented = Vec::with_capacity(rl.edges.len());
        for (&(eidx, fwd), (pc, err)) in rl.edges.iter().zip(chosen) {
            if err > u.tol {
                edge_gaps.push((eidx, err));
            }
            oriented.push(OrientedEdge {
                edge: eidx,
                forward: fwd,
                pcurve: pc,
            });
        }

        // Compute unwrapped 2D loop area and UV bounding box
        let (area, l_u, l_v) = loop_area_and_bounds(&oriented, edges, periodic_u, periodic_v)?;
        dom_u[0] = dom_u[0].min(l_u[0]);
        dom_u[1] = dom_u[1].max(l_u[1]);
        dom_v[0] = dom_v[0].min(l_v[0]);
        dom_v[1] = dom_v[1].max(l_v[1]);
        built_loops.push((Loop::Edges { edges: oriented }, area, rl.is_outer));
    }

    // Respect an explicit outer bound, otherwise use the largest area.
    let outer_idx = built_loops
        .iter()
        .enumerate()
        .filter(|(_, (l, _, _))| matches!(l, Loop::Edges { .. }))
        .max_by(|(_, (_, a, outer_a)), (_, (_, b, outer_b))| {
            outer_a
                .cmp(outer_b)
                .then_with(|| a.abs().total_cmp(&b.abs()))
        })
        .map(|(i, _)| i)
        .ok_or("no edge loop")?;
    if outer_idx != 0 {
        built_loops.swap(0, outer_idx);
    }

    let mut face_forward = sense;
    // Outer loop must be CCW (area > 0) relative to surface natural normal
    let outer_area = built_loops[0].1;
    if outer_area < 0.0 {
        for (l, a, _) in &mut built_loops {
            if let Loop::Edges { edges: es } = l {
                es.reverse();
                for oe in es {
                    oe.forward = !oe.forward;
                }
                *a = -*a;
            }
        }
        face_forward = !face_forward;
    }
    // Inner loops must be CW (area < 0)
    for (l, a, _) in built_loops.iter_mut().skip(1) {
        if *a > 0.0 {
            if let Loop::Edges { edges: es } = l {
                es.reverse();
                for oe in es {
                    oe.forward = !oe.forward;
                }
                *a = -*a;
            }
        }
    }

    // Domain clamped to spline knot range where applicable, padded slightly if degenerate
    let domain = finalize_domain(&surface, dom_u, dom_v)?;
    let loops = built_loops.into_iter().map(|(l, _, _)| l).collect();

    Ok(BuiltFace {
        face: Face {
            surface,
            nurbs: None,
            domain,
            loops,
        },
        forward: face_forward,
        edge_gaps,
        vertex_tolerances: Vec::new(),
    })
}

fn collect_raw_v_bounds(raw: &RawPcurve, interval: [f64; 2], v_min: &mut f64, v_max: &mut f64) {
    match raw {
        RawPcurve::Line { origin, dir } => {
            let v0 = origin[1] + interval[0] * dir[1];
            let v1 = origin[1] + interval[1] * dir[1];
            *v_min = v_min.min(v0).min(v1);
            *v_max = v_max.max(v0).max(v1);
        }
        RawPcurve::Spline { points, .. } => {
            for p in points {
                *v_min = v_min.min(p[1]);
                *v_max = v_max.max(p[1]);
            }
        }
        RawPcurve::RationalSpline { homogeneous, .. } => {
            for h in homogeneous {
                let v = h[1] / h[2];
                *v_min = v_min.min(v);
                *v_max = v_max.max(v);
            }
        }
        RawPcurve::Circle { origin, radius, .. } => {
            *v_min = v_min.min(origin[1] - radius.abs());
            *v_max = v_max.max(origin[1] + radius.abs());
        }
        RawPcurve::Ellipse { origin, r1, r2, .. } => {
            let r = r1.abs().max(r2.abs());
            *v_min = v_min.min(origin[1] - r);
            *v_max = v_max.max(origin[1] + r);
        }
    }
}

fn pcurve_ends(pc: &Curve2, interval: [f64; 2], forward: bool) -> FastResult<([f64; 2], [f64; 2])> {
    let a = eval_curve2(pc, interval[0]).ok_or("pcurve start eval")?;
    let b = eval_curve2(pc, interval[1]).ok_or("pcurve end eval")?;
    Ok(if forward { (a, b) } else { (b, a) })
}

fn periodic_dist2(a: [f64; 2], b: [f64; 2], pu: Option<f64>, pv: Option<f64>) -> f64 {
    let mut du = a[0] - b[0];
    let mut dv = a[1] - b[1];
    if let Some(p) = pu {
        du -= p * (du / p).round();
    }
    if let Some(p) = pv {
        dv -= p * (dv / p).round();
    }
    du.hypot(dv)
}

fn choose_loop_pcurves(
    loop_edges: &[(u32, bool)],
    cands: &[Vec<(Curve2, f64)>],
    edges: &[ParsedEdge],
    pu: Option<f64>,
    pv: Option<f64>,
) -> FastResult<Vec<(Curve2, f64)>> {
    let m = loop_edges.len();
    let mut chosen: Vec<Option<(Curve2, f64)>> = vec![None; m];

    // Pick unambiguous ones (or lowest-error if not a seam pair)
    let mut multi: Vec<usize> = Vec::new();
    for i in 0..m {
        if cands[i].len() == 1 {
            chosen[i] = Some(cands[i][0].clone());
        } else {
            // Check if this edge appears twice in the loop (a seam edge!)
            let eidx = loop_edges[i].0;
            let count = loop_edges.iter().filter(|&&(e, _)| e == eidx).count();
            if count >= 2 {
                multi.push(i);
            } else {
                // Non-seam edge with multiple candidates: pick lowest 3D error
                let best = cands[i]
                    .iter()
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .unwrap()
                    .clone();
                chosen[i] = Some(best);
            }
        }
    }

    if !multi.is_empty() {
        // Resolve each seam pair (or ambiguous edge) by matching exact (unwrapped) 2D neighbor endpoints
        for &i in &multi {
            let prev = (i + m - 1) % m;
            let next = (i + 1) % m;
            let (eidx, fwd) = loop_edges[i];
            let interval = edges[eidx as usize].interval;

            let prev_end = chosen[prev].as_ref().and_then(|(pc, _)| {
                pcurve_ends(
                    pc,
                    edges[loop_edges[prev].0 as usize].interval,
                    loop_edges[prev].1,
                )
                .ok()
                .map(|(_, e)| e)
            });
            let next_start = chosen[next].as_ref().and_then(|(pc, _)| {
                pcurve_ends(
                    pc,
                    edges[loop_edges[next].0 as usize].interval,
                    loop_edges[next].1,
                )
                .ok()
                .map(|(s, _)| s)
            });

            let mut best_k = 0usize;
            let mut best_score = f64::INFINITY;
            for (k, (pc, _)) in cands[i].iter().enumerate() {
                let (s, e) = pcurve_ends(pc, interval, fwd)?;
                // Note: for seams, we want exact 2D distance (NO periodic wrap!) to distinguish u=0 vs u=2pi!
                let mut score = 0.0;
                if let Some(pe) = prev_end {
                    score += dist2(pe, s);
                }
                if let Some(ns) = next_start {
                    score += dist2(e, ns);
                }
                if prev_end.is_none() && next_start.is_none() {
                    // Fallback to periodic dist
                    score = periodic_dist2(s, e, pu, pv);
                }
                if score < best_score {
                    best_score = score;
                    best_k = k;
                }
            }
            chosen[i] = Some(cands[i][best_k].clone());
        }
    }

    chosen
        .into_iter()
        .map(|o| o.ok_or_else(|| "unresolved pcurve".into()))
        .collect()
}

fn loop_area_and_bounds(
    oriented: &[OrientedEdge],
    edges: &[ParsedEdge],
    pu: Option<f64>,
    pv: Option<f64>,
) -> FastResult<(f64, [f64; 2], [f64; 2])> {
    let mut poly: Vec<[f64; 2]> = Vec::with_capacity(oriented.len() * 8);
    let mut prev_pt: Option<[f64; 2]> = None;
    let mut shift = [0.0, 0.0];
    let mut u_box = [f64::INFINITY, f64::NEG_INFINITY];
    let mut v_box = [f64::INFINITY, f64::NEG_INFINITY];

    for oe in oriented {
        let [t0, t1] = edges[oe.edge as usize].interval;
        let ev = solidcore_convert::curve2(&oe.pcurve)
            .evaluator()
            .ok_or("curve2 eval")?;
        let steps = 8usize;
        let mut pts = Vec::with_capacity(steps + 1);
        for k in 0..=steps {
            let f = k as f64 / steps as f64;
            let t = if oe.forward {
                t0 + (t1 - t0) * f
            } else {
                t1 - (t1 - t0) * f
            };
            let q = ev.eval(t.clamp(t0, t1)).ok_or("pcurve sample eval")?;
            pts.push(q);
        }
        if let (Some(prev), Some(&first)) = (prev_pt, pts.first()) {
            if let Some(p) = pu {
                shift[0] = p * ((prev[0] - first[0]) / p).round();
            }
            if let Some(p) = pv {
                shift[1] = p * ((prev[1] - first[1]) / p).round();
            }
        }
        for (k, q) in pts.iter().enumerate() {
            let u = q[0] + shift[0];
            let v = q[1] + shift[1];
            u_box[0] = u_box[0].min(u);
            u_box[1] = u_box[1].max(u);
            v_box[0] = v_box[0].min(v);
            v_box[1] = v_box[1].max(v);
            if k < steps {
                poly.push([u, v]);
            }
        }
        if let Some(&last) = pts.last() {
            prev_pt = Some([last[0] + shift[0], last[1] + shift[1]]);
        }
    }

    let mut area2 = 0.0;
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        area2 += a[0] * b[1] - b[0] * a[1];
    }
    Ok((0.5 * area2, u_box, v_box))
}

fn finalize_domain(
    surface: &Surface,
    mut u: [f64; 2],
    mut v: [f64; 2],
) -> FastResult<[[f64; 2]; 2]> {
    if !(u[0].is_finite() && u[1].is_finite() && v[0].is_finite() && v[1].is_finite()) {
        return Err("non-finite face domain".into());
    }
    if u[1] - u[0] < 1e-9 {
        u[0] -= 1e-4;
        u[1] += 1e-4;
    }
    if v[1] - v[0] < 1e-9 {
        v[0] -= 1e-4;
        v[1] += 1e-4;
    }
    match surface {
        Surface::Spline {
            u_knots,
            v_knots,
            points,
        } => {
            let nu = points.len();
            let nv = points[0].len();
            let ud = u_knots.len() - nu - 1;
            let vd = v_knots.len() - nv - 1;
            let (ku0, ku1) = (u_knots[ud], u_knots[nu]);
            let (kv0, kv1) = (v_knots[vd], v_knots[nv]);
            u[0] = u[0].clamp(ku0, ku1);
            u[1] = u[1].clamp(ku0, ku1);
            v[0] = v[0].clamp(kv0, kv1);
            v[1] = v[1].clamp(kv0, kv1);
            if u[1] <= u[0] {
                u = [ku0, ku1];
            }
            if v[1] <= v[0] {
                v = [kv0, kv1];
            }
        }
        Surface::RationalSpline {
            u_knots,
            v_knots,
            homogeneous,
        } => {
            let nu = homogeneous.len();
            let nv = homogeneous[0].len();
            let ud = u_knots.len() - nu - 1;
            let vd = v_knots.len() - nv - 1;
            let (ku0, ku1) = (u_knots[ud], u_knots[nu]);
            let (kv0, kv1) = (v_knots[vd], v_knots[nv]);
            u[0] = u[0].clamp(ku0, ku1);
            u[1] = u[1].clamp(ku0, ku1);
            v[0] = v[0].clamp(kv0, kv1);
            v[1] = v[1].clamp(kv0, kv1);
            if u[1] <= u[0] {
                u = [ku0, ku1];
            }
            if v[1] <= v[0] {
                v = [kv0, kv1];
            }
        }
        Surface::Sphere { .. } => {
            let half = std::f64::consts::FRAC_PI_2;
            v[0] = v[0].clamp(-half, half);
            v[1] = v[1].clamp(-half, half);
        }
        _ => {}
    }
    Ok([u, v])
}

// --- Top-level reader ---

pub fn display_mesh(bytes: &[u8]) -> FastResult<Vec<DisplayPart>> {
    let scan = ScanTable::scan(bytes)?;
    let parts = layout::parts(&scan)?;
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(12));
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .stack_size(8 << 20)
        .build()
        .map_err(|e| e.to_string())?;
    pool.install(|| {
        parts
            .into_par_iter()
            .map(|part| {
                let mesh = build_body(&scan, part.units, &part.faces)
                    .and_then(|body| tessellate(&body))
                    .or_else(|err| {
                        // A lone solid can have multiple unit contexts without being an assembly.
                        if scan.solids.len() == 1 && part.placements.len() == 1 {
                            return Err(err);
                        }
                        // Isolate a difficult component instead of repeating the other
                        // components' work or converting a repeated part at every occurrence.
                        let body = recover::part(&scan, &part)?;
                        tessellate(&body)
                    })
                    .map_err(|e| format!("part #{}: {e}", part.item))?;
                Ok(DisplayPart {
                    mesh,
                    placements: part.placements,
                })
            })
            .collect()
    })
}

fn tessellate(b: &Brep) -> FastResult<solidcore_tess::Mesh> {
    if b.faces.is_empty() || b.edges.iter().any(|e| e.uses.len() != 2) {
        return Err("incomplete closed shell".into());
    }
    let size = brep_size(b);
    if !size.is_finite() || size <= 0.0 {
        return Err("invalid size".into());
    }
    let tolerance = solidcraft_kernel_solidcore::display_tolerance(size);
    let (plan, stats) = solidcore_tess::plan(b, &tolerance, size).map_err(|e| e.to_string())?;
    if !stats.unmeshed.is_empty()
        || !stats.lenient.is_empty()
        || !stats.unsampled_edges.is_empty()
        || !stats.over_tolerance.is_empty()
        || plan.faces.len() != b.faces.len()
        || plan.faces.iter().any(|f| f.triangles.is_empty())
    {
        return Err(format!(
            "incomplete plan: {} of {} faces, {} refused, {} lenient, {} over tolerance",
            plan.faces.len(),
            b.faces.len(),
            stats.unmeshed.len(),
            stats.lenient.len(),
            stats.over_tolerance.len()
        ));
    }
    let (mesh, failed) = plan.evaluate();
    let mut seen = vec![false; b.faces.len()];
    for &face in &mesh.tri_face {
        *seen.get_mut(face as usize).ok_or("invalid face index")? = true;
    }
    if !failed.is_empty() || seen.contains(&false) || mesh.tri_face.len() != mesh.triangles.len() {
        return Err("incomplete mesh".into());
    }
    Ok(mesh)
}

fn build_body(scan: &ScanTable<'_>, u: Units, face_ids: &[u32]) -> FastResult<Brep> {
    let mut edge_ids = Vec::new();
    let mut edge_map = HashMap::new();
    let mut vert_ids = Vec::new();
    let mut vert_map = HashMap::new();
    for &fid in face_ids {
        collect_face_topology(
            scan,
            fid,
            &mut edge_ids,
            &mut edge_map,
            &mut vert_ids,
            &mut vert_map,
        )?;
    }

    let mut vertices: Vec<Vertex> = Vec::with_capacity(vert_ids.len());
    for &vid in &vert_ids {
        let mut vc = Cur::new(scan.get(vid)?);
        if vc.ident() != b"VERTEX_POINT" {
            return Err(format!("#{vid}: expected VERTEX_POINT"));
        }
        vc.expect(b'(')?;
        vc.skip_val()?;
        vc.comma()?;
        let pt = read_point3(scan, vc.ref_id()?, u.len)?;
        vertices.push(Vertex {
            point: pt,
            tolerance: u.tol,
        });
    }

    let parsed_edges = edge_ids
        .par_iter()
        .map(|&eid| parse_edge(scan, eid, &vert_map, &vertices, u))
        .collect::<FastResult<Vec<_>>>()?;
    let mut built_faces = face_ids
        .par_iter()
        .map(|&fid| build_face(scan, fid, &edge_map, &vert_map, &parsed_edges, u))
        .collect::<Vec<_>>();
    recover::faces(
        scan,
        u,
        face_ids,
        &mut built_faces,
        &edge_map,
        &parsed_edges,
        &vertices,
    )?;
    let mut brep_edges: Vec<Edge> = parsed_edges
        .into_iter()
        .map(|pe| Edge {
            curve: pe.curve,
            nurbs: None,
            interval: pe.interval,
            vertices: pe.vertices,
            tolerance: u.tol,
            uses: Vec::new(),
        })
        .collect();

    let mut brep_faces: Vec<Face> = Vec::with_capacity(built_faces.len());
    let mut face_forwards: Vec<bool> = Vec::with_capacity(built_faces.len());

    for (fi, bf) in built_faces.into_iter().enumerate() {
        let bf = bf?;
        for (id, tolerance) in bf.vertex_tolerances {
            let v = &mut vertices[id as usize];
            v.tolerance = v.tolerance.max(tolerance);
        }
        for (eidx, gap) in bf.edge_gaps {
            let e = &mut brep_edges[eidx as usize];
            e.tolerance = e.tolerance.max(gap * 1.15);
        }
        for (li, l) in bf.face.loops.iter().enumerate() {
            if let Loop::Edges { edges: es } = l {
                for (pos, oe) in es.iter().enumerate() {
                    brep_edges[oe.edge as usize].uses.push(EdgeUseRef {
                        face: fi as u32,
                        r#loop: li as u32,
                        position: pos as u32,
                        upper: !oe.forward,
                    });
                }
            }
        }
        brep_faces.push(bf.face);
        face_forwards.push(bf.forward);
    }

    let shell = Shell::Faces {
        faces: face_forwards
            .into_iter()
            .enumerate()
            .map(|(i, forward)| OrientedFace {
                face: i as u32,
                forward,
            })
            .collect(),
        wires: Vec::new(),
    };
    Ok(Brep {
        version: brep::VERSION,
        tolerance: u.tol,
        regions: vec![
            Region {
                shells: vec![0],
                void: false
            };
            2
        ],
        shells: vec![shell],
        faces: brep_faces,
        edges: brep_edges,
        vertices,
    })
}

fn collect_face_topology(
    scan: &ScanTable<'_>,
    face_id: u32,
    edge_ids: &mut Vec<u32>,
    edge_map: &mut HashMap<u32, u32>,
    vert_ids: &mut Vec<u32>,
    vert_map: &mut HashMap<u32, u32>,
) -> FastResult<()> {
    let mut c = Cur::new(scan.get(face_id)?);
    let _ = c.ident();
    c.expect(b'(')?;
    c.skip_val()?;
    c.comma()?;
    let bounds = c.ref_list()?;
    for bid in bounds {
        let mut bc = Cur::new(scan.get(bid)?);
        let _ = bc.ident();
        bc.expect(b'(')?;
        bc.skip_val()?;
        bc.comma()?;
        let lid = bc.ref_id()?;
        let mut lc = Cur::new(scan.get(lid)?);
        let lname = lc.ident();
        lc.expect(b'(')?;
        lc.skip_val()?;
        lc.comma()?;
        if lname == b"EDGE_LOOP" {
            for oe_id in lc.ref_list()? {
                let mut oec = Cur::new(scan.get(oe_id)?);
                let _ = oec.ident();
                oec.expect(b'(')?;
                oec.skip_val()?;
                oec.comma()?;
                oec.skip_val()?;
                oec.comma()?;
                oec.skip_val()?;
                oec.comma()?;
                let ec_id = oec.ref_id()?;
                if !edge_map.contains_key(&ec_id) {
                    let idx = edge_ids.len() as u32;
                    edge_ids.push(ec_id);
                    edge_map.insert(ec_id, idx);
                    let mut ecc = Cur::new(scan.get(ec_id)?);
                    if ecc.ident() != b"EDGE_CURVE" {
                        return Err(format!("#{ec_id}: expected EDGE_CURVE"));
                    }
                    ecc.expect(b'(')?;
                    ecc.skip_val()?;
                    ecc.comma()?;
                    let v1 = ecc.ref_id()?;
                    ecc.comma()?;
                    let v2 = ecc.ref_id()?;
                    for vid in [v1, v2] {
                        if !vert_map.contains_key(&vid) {
                            let vidx = vert_ids.len() as u32;
                            vert_ids.push(vid);
                            vert_map.insert(vid, vidx);
                        }
                    }
                }
            }
        } else if lname == b"VERTEX_LOOP" {
            let vid = lc.ref_id()?;
            if !vert_map.contains_key(&vid) {
                let vidx = vert_ids.len() as u32;
                vert_ids.push(vid);
                vert_map.insert(vid, vidx);
            }
        }
    }
    Ok(())
}

/// Compute box diagonal of vertices & edge midpoints (matching `solidcraft-kernel-solidcore::span_of`).
fn brep_size(brep: &Brep) -> f64 {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut add_p = |p: [f64; 3]| {
        if p[0].is_finite() && p[1].is_finite() && p[2].is_finite() {
            for k in 0..3 {
                min[k] = min[k].min(p[k]);
                max[k] = max[k].max(p[k]);
            }
        }
    };
    for v in &brep.vertices {
        add_p(v.point);
    }
    for e in &brep.edges {
        if let Ok(kc) = solidcore_convert::curve(e.parameters()) {
            if let Ok(ce) = CurveEval::new(&kc) {
                let [t0, t1] = e.interval;
                for i in 1..4 {
                    if let Some(p) = ce.point(t0 + (t1 - t0) * (i as f64 / 4.0)) {
                        add_p([p.x, p.y, p.z]);
                    }
                }
            }
        }
    }
    if min[0].is_finite() {
        let d = (max[0] - min[0])
            .hypot(max[1] - min[1])
            .hypot(max[2] - min[2]);
        if d.is_finite() && d > 0.0 { d } else { 0.0 }
    } else {
        0.0
    }
}
