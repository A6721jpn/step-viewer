mod fast_step;

use solidcraft_kernel_solidcore::{display_tolerance, step_import_unchecked};
use std::error::Error;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::PathBuf;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() {
    if let Err(error) = convert() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn convert() -> Result<()> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let input = args.next().ok_or("Missing STEP path")?;
    let output = args.next().ok_or("Missing mesh path")?;
    if args.next().is_some() {
        return Err("Expected an input path and a mesh path".into());
    }
    if fs::metadata(&input)?.len() > 512 * 1024 * 1024 {
        return Err("STEP files above 512 MiB are not supported".into());
    }
    let text = fs::read_to_string(input)?;
    let mut out = BufWriter::with_capacity(256 * 1024, File::create(output)?);
    // Only commit a direct mesh if every source face made it into the display.
    // SolidCraft resolves assembly placements and visibility before meshing.
    match std::panic::catch_unwind(|| fast_step::display_mesh(text.as_bytes())) {
        Ok(Ok(parts)) => {
            drop(text);
            for part in parts {
                if part.placements.as_slice() != [fast_step::IDENTITY] {
                    out.write_all(b"SCINST01")?;
                    out.write_all(&(part.placements.len() as u64).to_le_bytes())?;
                    for value in part.placements.iter().flatten().flatten() {
                        out.write_all(&value.to_le_bytes())?;
                    }
                }
                write_mesh(&mut out, &part.mesh)?;
            }
            out.flush()?;
            return Ok(());
        }
        Ok(Err(reason)) => eprintln!("Full STEP import: {reason}"),
        Err(_) => eprintln!("Full STEP import after display reader failure"),
    }
    solidcore_step::assembly::parallel_faces::enable(solidcraft_kernel_solidcore::import_trims());
    let import = step_import_unchecked(&text)?;
    drop(text);
    let mut visible = 0;
    for entry in import.bodies {
        if entry.hidden {
            continue;
        }
        let body = entry.body;
        let mesh = body.mesh(&display_tolerance(body.size()))?;
        if mesh.triangles.is_empty() {
            continue;
        }
        write_mesh(&mut out, &mesh)?;
        visible += 1;
    }
    if visible == 0 {
        return Err("SolidCore did not find a visible surface in this STEP".into());
    }
    out.flush()?;
    for warning in import.warnings {
        eprintln!("{warning}");
    }
    Ok(())
}

fn write_mesh(out: &mut impl Write, mesh: &solidcore_tess::Mesh) -> Result<()> {
    let normals = mesh.normals.len() == mesh.positions.len();
    let triangle_values = mesh.triangles.len() * 3;
    out.write_all(if normals { b"SCMESH02" } else { b"SCMESH01" })?;
    out.write_all(&((mesh.positions.len() * 3) as u64).to_le_bytes())?;
    out.write_all(&(triangle_values as u64).to_le_bytes())?;
    if normals {
        out.write_all(&((triangle_values * 3) as u64).to_le_bytes())?;
    }
    for p in &mesh.positions {
        for value in [p.x, p.y, p.z] {
            out.write_all(&value.to_le_bytes())?;
        }
    }
    for triangle in &mesh.triangles {
        for index in triangle {
            out.write_all(&index.to_le_bytes())?;
        }
    }
    if normals {
        for index in mesh.triangles.iter().flatten() {
            let n = mesh
                .normals
                .get(*index as usize)
                .ok_or("Invalid normal index")?;
            for value in [n.x, n.y, n.z] {
                out.write_all(&value.to_le_bytes())?;
            }
        }
    }
    Ok(())
}
