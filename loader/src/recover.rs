//! Recover individual trims with the same SolidCore reader as full import.
//! Never join an edge whose identity, interval or direction is uncertain.
use super::{
    BuiltFace, CurveEval, FastResult, HashMap, Loop, ParsedEdge, ScanTable, Shell, Units, Vertex,
    checkpoints, dist3, layout, remap_curve2,
};
use rayon::prelude::*;
use solidcore_step::{p21, topology, units};

fn context(u: Units) -> units::Context {
    units::Context {
        units: solidcore_step::read::Units {
            len: u.len,
            ang: u.ang,
        },
        uncertainty: Some(u.tol),
    }
}

pub(super) fn part(scan: &ScanTable<'_>, part: &layout::Part) -> FastResult<super::Brep> {
    let text = layout::subset(scan, &[part.item], false)?;
    let ex = p21::parse(&text).map_err(|e| e.to_string())?;
    drop(text);
    let solid = topology::read_solid_with(
        &ex,
        part.item.into(),
        context(part.units),
        solidcraft_kernel_solidcore::import_trims(),
    )?;
    let mut expected: std::collections::HashSet<_> =
        part.faces.iter().map(|&f| u64::from(f)).collect();
    if solid.face_origin.len() != solid.brep.faces.len()
        || solid.face_origin.iter().any(|id| !expected.remove(id))
        || !expected.is_empty()
    {
        return Err("changed assembly topology".into());
    }
    Ok(solid.brep)
}

pub(super) fn faces(
    scan: &ScanTable<'_>,
    u: Units,
    ids: &[u32],
    built: &mut [FastResult<BuiltFace>],
    edge_map: &HashMap<u32, u32>,
    edges: &[ParsedEdge],
    vertices: &[Vertex],
) -> FastResult<()> {
    let failed: Vec<_> = ids
        .iter()
        .zip(built.iter())
        .filter_map(|(&id, face)| face.is_err().then_some(id))
        .collect();
    if failed.is_empty() {
        return Ok(());
    }
    // Avoid materializing an entire second STEP tree on large unsupported inputs.
    if failed.len() > 128 {
        return Err("many faces require full STEP conversion".into());
    }
    let text = layout::subset(scan, &failed, false)?;
    let ex = p21::parse(&text).map_err(|e| e.to_string())?;
    drop(text);
    let context = context(u);
    built
        .par_iter_mut()
        .zip(ids)
        .try_for_each(|(slot, &id)| -> FastResult<()> {
            if slot.is_ok() {
                return Ok(());
            }
            let solid = topology::read_solid_with(
                &ex,
                id.into(),
                context,
                solidcraft_kernel_solidcore::import_trims(),
            )?;
            let mut local = solid.brep;
            if local.faces.len() != 1
                || local.shells.len() != 1
                || solid.face_origin != [u64::from(id)]
            {
                return Err(format!("changed topology at face #{id}"));
            }
            let forward = match &local.shells[0] {
                Shell::Faces { faces, .. } if faces.len() == 1 => faces[0].forward,
                _ => return Err("ambiguous face orientation".into()),
            };
            let mut face = local.faces.pop().ok_or("missing face")?;
            let mut vertex_tolerances = Vec::new();
            let mut edge_gaps = Vec::new();
            for boundary in &mut face.loops {
                let Loop::Edges { edges: uses } = boundary else {
                    return Err("unmapped vertex loop".into());
                };
                for oe in uses {
                    let i = oe.edge as usize;
                    let source = solid
                        .edge_origin
                        .get(i)
                        .copied()
                        .flatten()
                        .and_then(|id| u32::try_from(id).ok())
                        .ok_or("unmapped kernel edge")?;
                    let idx = *edge_map.get(&source).ok_or("unknown kernel edge")?;
                    let target = &edges[idx as usize];
                    let original = &local.edges[i];
                    let curve = solidcore_convert::curve(original.parameters())
                        .map_err(|e| e.to_string())?;
                    let eval = CurveEval::new(&curve).map_err(|e| e.to_string())?;
                    let mut errors = [0.0_f64; 2];
                    for (j, t) in checkpoints(original.interval).into_iter().enumerate() {
                        let p = eval.point(t).ok_or("invalid kernel edge interval")?;
                        for (d, k) in [j, 4 - j].into_iter().enumerate() {
                            let gap = dist3([p.x, p.y, p.z], target.sample_pts[k]);
                            if !gap.is_finite() {
                                return Err("invalid kernel edge sample".into());
                            }
                            errors[d] = errors[d].max(gap);
                        }
                    }
                    let reverse = errors[1] < errors[0];
                    if errors[usize::from(reverse)] > super::MAX_BOUNDARY_GAP {
                        return Err(format!("kernel changed edge #{source}: {errors:?}"));
                    }
                    for (j, &v) in original.vertices.iter().enumerate() {
                        let target_id = target.vertices[j ^ usize::from(reverse)];
                        let vertex = &local.vertices[v as usize];
                        if dist3(vertex.point, vertices[target_id as usize].point) > 1e-6 {
                            return Err(format!("kernel changed vertex on edge #{source}"));
                        }
                        vertex_tolerances.push((target_id, vertex.tolerance));
                    }
                    let [a, b] = target.interval;
                    oe.pcurve = remap_curve2(&oe.pcurve, a, b, reverse)?;
                    oe.forward ^= reverse;
                    oe.edge = idx;
                    edge_gaps.push((idx, original.tolerance));
                }
            }
            *slot = Ok(BuiltFace {
                face,
                forward,
                edge_gaps,
                vertex_tolerances,
            });
            Ok(())
        })
}
