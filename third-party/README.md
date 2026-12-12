# Third-party notices

StepViewer uses [SolidCraft v0.60.1](https://github.com/tangency-labs/solidcraft/tree/v0.60.1) and its copy of SolidCore 1.0.1.

- SolidCore is distributed under [Apache-2.0](SolidCore-LICENSE). See the [notice](SolidCore-NOTICE) and [attribution](SolidCore-ATTRIBUTION.md) for the original work, including NVIDIA USD BRep.
- SolidCraft provides its code under [MIT](SolidCraft-LICENSE-MIT) or [Apache-2.0](SolidCraft-LICENSE-APACHE). See the [notice](SolidCraft-NOTICE).

StepViewer adapts the SolidCore STEP face processing for parallel use and extends SolidCraft's assembly reader to expose part placements for viewing. The two adapted files in the loader identify their source and carry the Apache-2.0 license. The build applies these changes to a local copy of the upstream source.

The Windows packages include the upstream notices, attribution, dependency licenses and a notice for the Microsoft Visual C++ runtime in the Licenses folder. The third-party licenses apply to their respective components.
