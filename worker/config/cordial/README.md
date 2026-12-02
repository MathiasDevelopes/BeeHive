FastFlag profiles the agent merges into each Cordial profile's `flags.json`
before a launch (`BEEHIVE_GRAPHICS=lean|aggressive|off`). Your own flags in that
file are kept; only these keys are overwritten.

Every key here is on Roblox's public allowlist (`DFStringAllowedPublicFlags`,
18 names as of 2026-12-02); anything else is silently ignored by the engine.
The frame cap is not a flag: the agent sets `CORDIAL_FRAME_RATE_LIMIT`.

`aggressive` also pauses the lighting voxelizer and collapses CSG detail. That
changes how the world is lit, which can shift colours the macro matches on, so
check detection before using it.
