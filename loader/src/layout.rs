//! Keep the original assembly graph, but leave geometry in the source byte table.
use super::{Cur, FastResult, ScanTable, Units, cross3, dot3, read_units};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

type Matrix = [[f64; 4]; 4];
pub const IDENTITY: Matrix = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];

pub struct DisplayPart {
    pub mesh: solidcore_tess::Mesh,
    pub placements: Vec<Matrix>,
}

pub(super) struct Part {
    pub item: u32,
    pub units: Units,
    pub faces: Vec<u32>,
    pub placements: Vec<Matrix>,
}

// Follow references, including direction vectors, representation maps and unit
// definitions. Entity numbers inside quoted strings or comments are not links.
pub(super) fn subset(scan: &ScanTable<'_>, roots: &[u32], layout_only: bool) -> FastResult<String> {
    let start = super::find_data_section(scan.bytes, 0).ok_or("missing DATA section")?;
    let mut text = std::str::from_utf8(&scan.bytes[..start])
        .map_err(|e| e.to_string())?
        .to_owned();
    let mut queue = roots.to_vec();
    let mut seen = HashSet::new();
    while let Some(id) = queue.pop() {
        if !seen.insert(id) {
            continue;
        }
        let body = scan.get(id)?;
        if layout_only && (body.starts_with(b"CLOSED_SHELL") || body.starts_with(b"OPEN_SHELL")) {
            let kind = if body.starts_with(b"OPEN_SHELL") {
                "OPEN_SHELL"
            } else {
                "CLOSED_SHELL"
            };
            writeln!(text, "#{id}={kind}('',());").unwrap();
            continue;
        }
        writeln!(
            text,
            "#{id}={};",
            std::str::from_utf8(body).map_err(|e| e.to_string())?
        )
        .unwrap();
        let mut c = Cur::new(body);
        while c.p < body.len() {
            match body[c.p] {
                b'#' => queue.push(c.ref_id()?),
                b'\'' => c.skip_str()?,
                b'/' if body.get(c.p + 1) == Some(&b'*') => c.ws(),
                _ => c.p += 1,
            }
        }
    }
    text.push_str("ENDSEC;\nEND-ISO-10303-21;\n");
    Ok(text)
}

fn rigid(m: &Matrix) -> bool {
    if !m.iter().flatten().all(|x| x.is_finite()) || m[3][3] != 1.0 {
        return false;
    }
    let [x, y, z] = [0, 1, 2].map(|i| [m[i][0], m[i][1], m[i][2]]);
    let close = |d: f64| d.abs() < 1e-8;
    (0..3).all(|i| m[i][3] == 0.)
        && [x, y, z].iter().all(|v| close(dot3(*v, *v) - 1.))
        && close(dot3(x, y))
        && close(dot3(y, z))
        && close(dot3(z, x))
        && close(dot3(cross3(x, y), z) - 1.)
}

fn shell_faces(scan: &ScanTable<'_>, item: u32) -> FastResult<Vec<u32>> {
    let mut solid = Cur::new(scan.get(item)?);
    let kind = solid.ident();
    solid.expect(b'(')?;
    solid.skip_val()?;
    solid.comma()?;
    let shell_id = match kind {
        b"MANIFOLD_SOLID_BREP" => solid.ref_id()?,
        b"SHELL_BASED_SURFACE_MODEL" => {
            let ids = solid.ref_list()?;
            if ids.len() != 1 {
                return Err("multiple shells in surface model".into());
            }
            ids[0]
        }
        _ => return Err("unsupported part".into()),
    };
    let mut shell = Cur::new(scan.get(shell_id)?);
    if shell.ident() != b"CLOSED_SHELL" {
        return Err("expected a closed shell".into());
    }
    shell.expect(b'(')?;
    shell.skip_val()?;
    shell.comma()?;
    shell.ref_list()
}

pub(super) fn parts(scan: &ScanTable<'_>) -> FastResult<Vec<Part>> {
    let mut parts = Vec::with_capacity(scan.solids.len());
    let mut by_id = HashMap::new();
    let mut seen_faces = HashSet::with_capacity(scan.face_count);
    for &item in &scan.solids {
        let faces = shell_faces(scan, item)?;
        if faces.is_empty() || faces.iter().any(|&id| !seen_faces.insert(id)) {
            return Err("ambiguous shell membership".into());
        }
        by_id.insert(item, parts.len());
        parts.push(Part {
            item,
            faces,
            units: Units {
                len: 1.,
                ang: 1.,
                tol: 0.001,
            },
            placements: Vec::new(),
        });
    }
    if seen_faces.len() != scan.face_count {
        return Err("unassigned faces".into());
    }
    if !scan.needs_layout {
        parts[0].units = read_units(scan)?;
        parts[0].placements.push(IDENTITY);
        return Ok(parts);
    }
    let occurrences =
        solidcraft_kernel_solidcore::stepviewer_layout(&subset(scan, &scan.structure, true)?)?;
    let mut covered = HashSet::new();
    for (id, context, placement, hidden) in occurrences {
        let item = u32::try_from(id).map_err(|_| "invalid part id")?;
        let part = &mut parts[*by_id.get(&item).ok_or("unknown assembly part")?];
        covered.insert(item);
        if hidden {
            continue;
        }
        let units = Units {
            len: context.units.len,
            ang: context.units.ang,
            tol: context.uncertainty.unwrap_or(1e-3).max(1e-7),
        };
        if !rigid(&placement)
            || ![units.len, units.ang, units.tol]
                .iter()
                .all(|v| v.is_finite() && *v > 0.)
        {
            return Err("unsupported assembly transform or units".into());
        }
        if !part.placements.is_empty()
            && (part.units.len != units.len
                || part.units.ang != units.ang
                || part.units.tol != units.tol)
        {
            return Err("inconsistent units on repeated part".into());
        }
        part.units = units;
        part.placements.push(placement);
    }
    if covered.len() != parts.len() {
        return Err("unplaced assembly part".into());
    }
    parts.retain(|p| !p.placements.is_empty());
    if parts.is_empty() {
        return Err("no visible parts".into());
    }
    Ok(parts)
}
