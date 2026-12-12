// StepViewer adaptation of SolidCore's STEP face processing. Apache-2.0.
use super::{Assembly, BSurface, Bound, Curve2, EdgeB, FaceB, R, Trims, Vertex};
use std::sync::OnceLock;

type FaceResult = R<(Vec<Vec<Curve2>>, [[f64; 2]; 2], bool, Option<BSurface>)>;
static TRIMS: OnceLock<&'static (dyn Trims + Sync)> = OnceLock::new();

/// Enable independent face work in the standalone viewer's STEP loader.
pub fn enable(trims: &'static (dyn Trims + Sync)) {
    let _ = TRIMS.set(trims);
}

struct FaceInput {
    face: FaceB,
    edges: Vec<(u32, EdgeB)>,
    vertices: Vec<(u32, Vertex)>,
    raised: Vec<u32>,
}

impl FaceInput {
    fn new(assembly: &Assembly<'_>, index: usize) -> Option<Self> {
        let face = assembly.faces.get(index)?.clone();
        if face.given.is_some() {
            return None;
        }
        let mut edge_ids = Vec::new();
        let mut vertex_ids = Vec::new();
        for bound in &face.loops {
            match bound {
                Bound::Edges(uses) => edge_ids.extend(uses.iter().map(|&(e, _)| e)),
                Bound::Vertex(v) => vertex_ids.push(*v),
            }
        }
        edge_ids.sort_unstable();
        edge_ids.dedup();
        let edges: Vec<_> = edge_ids
            .iter()
            .map(|&e| Some((e, assembly.edges.get(e as usize)?.clone())))
            .collect::<Option<_>>()?;
        vertex_ids.extend(edges.iter().flat_map(|(_, edge)| edge.vertices));
        vertex_ids.sort_unstable();
        vertex_ids.dedup();
        let vertices = vertex_ids
            .into_iter()
            .map(|v| Some((v, assembly.vertices.get(v as usize)?.clone())))
            .collect::<Option<_>>()?;
        let raised = edge_ids
            .into_iter()
            .filter(|e| assembly.raised_edges.contains(e))
            .collect();
        Some(Self {
            face,
            edges,
            vertices,
            raised,
        })
    }

    fn unchanged(&self, assembly: &Assembly<'_>) -> bool {
        self.edges.iter().all(|(id, edge)| {
            let current = &assembly.edges[*id as usize];
            current.tolerance == edge.tolerance
                && current.pcurve_tolerance == edge.pcurve_tolerance
                && assembly.raised_edges.contains(id) == self.raised.contains(id)
        }) && self
            .vertices
            .iter()
            .all(|(id, vertex)| assembly.vertices[*id as usize].tolerance == vertex.tolerance)
    }

    fn solve(&self, tol: f64, stated: f64, trims: &dyn Trims) -> Option<FaceOutput> {
        let local_edge = |e: u32| {
            self.edges
                .binary_search_by_key(&e, |(id, _)| *id)
                .ok()
                .map(|i| i as u32)
        };
        let local_vertex = |v: u32| {
            self.vertices
                .binary_search_by_key(&v, |(id, _)| *id)
                .ok()
                .map(|i| i as u32)
        };
        let mut local = Assembly::new(tol, Some(trims));
        local.stated = stated;
        local.vertices = self
            .vertices
            .iter()
            .map(|(_, vertex)| vertex.clone())
            .collect();
        for (_, edge) in &self.edges {
            let mut edge = edge.clone();
            edge.vertices = [
                local_vertex(edge.vertices[0])?,
                local_vertex(edge.vertices[1])?,
            ];
            local.edges.push(edge);
        }
        local.raised_edges = self
            .raised
            .iter()
            .copied()
            .map(local_edge)
            .collect::<Option<_>>()?;
        let mut face = self.face.clone();
        remap(&mut face, local_edge, local_vertex)?;
        local.faces.push(face);
        let result = local.face_pcurves(0).ok()?;
        let mut face = local.faces.pop()?;
        remap(
            &mut face,
            |i| self.edges.get(i as usize).map(|item| item.0),
            |i| self.vertices.get(i as usize).map(|item| item.0),
        )?;
        Some(FaceOutput {
            result,
            face,
            edges: local
                .edges
                .iter()
                .enumerate()
                .map(|(i, edge)| {
                    (
                        edge.tolerance,
                        edge.pcurve_tolerance,
                        local.raised_edges.contains(&(i as u32)),
                    )
                })
                .collect(),
            vertices: local.vertices.iter().map(|v| v.tolerance).collect(),
            reseamed: local.reseamed.contains(&0),
            inner_loops_turned: local.inner_loops_turned,
            loops_joined: local.loops_joined,
            loops_left_touching: local.loops_left_touching,
            patches_extended: local.patches_extended,
            sides_in_vertices: local.sides_in_vertices,
        })
    }
}

fn remap(
    face: &mut FaceB,
    edge: impl Fn(u32) -> Option<u32>,
    vertex: impl Fn(u32) -> Option<u32>,
) -> Option<()> {
    for bound in &mut face.loops {
        match bound {
            Bound::Edges(uses) => {
                for (e, _) in uses {
                    *e = edge(*e)?;
                }
            }
            Bound::Vertex(v) => *v = vertex(*v)?,
        }
    }
    Some(())
}

struct FaceOutput {
    result: (Vec<Vec<Curve2>>, [[f64; 2]; 2], bool, Option<BSurface>),
    face: FaceB,
    edges: Vec<(f64, f64, bool)>,
    vertices: Vec<f64>,
    reseamed: bool,
    inner_loops_turned: usize,
    loops_joined: usize,
    loops_left_touching: Vec<(u64, super::P3)>,
    patches_extended: usize,
    sides_in_vertices: usize,
}

impl FaceOutput {
    fn merge(self, assembly: &mut Assembly<'_>, index: usize, input: &FaceInput) -> FaceResult {
        assembly.faces[index] = self.face;
        for ((id, _), (tolerance, pcurve_tolerance, raised)) in input.edges.iter().zip(self.edges) {
            let edge = &mut assembly.edges[*id as usize];
            edge.tolerance = tolerance;
            edge.pcurve_tolerance = pcurve_tolerance;
            if raised {
                assembly.raised_edges.insert(*id);
            } else {
                assembly.raised_edges.remove(id);
            }
        }
        for ((id, _), tolerance) in input.vertices.iter().zip(self.vertices) {
            assembly.vertices[*id as usize].tolerance = tolerance;
        }
        if self.reseamed {
            assembly.reseamed.insert(index);
        }
        assembly.inner_loops_turned += self.inner_loops_turned;
        assembly.loops_joined += self.loops_joined;
        assembly
            .loops_left_touching
            .extend(self.loops_left_touching);
        assembly.patches_extended += self.patches_extended;
        assembly.sides_in_vertices += self.sides_in_vertices;
        Ok(self.result)
    }
}

pub(super) fn solve(assembly: &mut Assembly<'_>) -> Vec<FaceResult> {
    let count = assembly.faces.len();
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(6));
    let Some(&trims) = TRIMS.get().filter(|_| {
        assembly.trims.is_some() && assembly.source_bytes != 0 && count >= 24 && workers > 1
    }) else {
        return (0..count).map(|i| assembly.face_pcurves(i)).collect();
    };

    let mut results = Vec::with_capacity(count);
    let (tol, stated) = (assembly.tol, assembly.stated);
    for first in (0..count).step_by(48) {
        let input: Vec<_> = (first..(first + 48).min(count))
            .map(|index| FaceInput::new(assembly, index))
            .collect();
        let output = std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..workers)
                .map(|worker| {
                    let input = &input;
                    scope.spawn(move || {
                        (worker..input.len())
                            .step_by(workers)
                            .map(|i| {
                                (
                                    i,
                                    input[i]
                                        .as_ref()
                                        .and_then(|face| face.solve(tol, stated, trims)),
                                )
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            let mut output: Vec<Option<FaceOutput>> = (0..input.len()).map(|_| None).collect();
            for job in jobs {
                if let Ok(items) = job.join() {
                    for (index, result) in items {
                        output[index] = result;
                    }
                }
            }
            output
        });
        for (offset, (input, output)) in input.iter().zip(output).enumerate() {
            let index = first + offset;
            // Commit in the original order. Shared tolerances may invalidate a speculative result.
            let result = match (input, output) {
                (Some(input), Some(output)) if input.unchanged(assembly) => {
                    output.merge(assembly, index, input)
                }
                _ => assembly.face_pcurves(index),
            };
            results.push(result);
        }
    }
    results
}
