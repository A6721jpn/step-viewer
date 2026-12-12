// StepViewer extension to SolidCraft's STEP reader. Apache-2.0.
/// Return the part definition, units, world placement and visibility for each occurrence.
/// The input retains the assembly graph and omits the contents of the shells.
pub fn stepviewer_layout(
    text: &str,
) -> std::result::Result<Vec<(u64, solidcore_step::units::Context, [[f64; 4]; 4], bool)>, String> {
    let rd = LiveReading::with_selection_mode(text, 1, true, None, None)
        .map_err(|e| e.to_string())?
        .rd;
    if rd.cancelled || rd.bodies_cut || rd.plan.is_empty() || !rd.warnings.is_empty() {
        return Err(rd.warnings.keys().next().cloned().unwrap_or_else(|| "incomplete assembly".into()));
    }
    Ok(rd.plan.iter().map(|slot| {
        (slot.item, slot.units, rd.batches[slot.batch].m, rd.invisible.contains(&slot.item))
    }).collect())
}
