//! Names that the plug-in, `wsf`, the app and `xtask` must agree on (D56). This
//! file is the plug-in's; `wsf-platform` and `xtask` include it by path, so
//! each name exists once.

/// The bundle's folder name, in the app's `Contents/Resources` and in
/// [`INSTALL_DIR`].
pub const BUNDLE: &str = "WorkstationFabricMicrophone.driver";
/// Where `coreaudiod` loads HAL plug-ins from.
pub const INSTALL_DIR: &str = "/Library/Audio/Plug-Ins/HAL";
/// The bundle's executable in `Contents/MacOS`: the `cdylib`, renamed.
pub const EXECUTABLE: &str = "WorkstationFabricMicrophone";
/// The bundle's `CFBundleIdentifier`, also its signing identifier.
pub const BUNDLE_ID: &str = "workstation-fabric.microphone";
/// The device's UID, by which `wsf` finds it.
pub const DEVICE_UID: &str = "workstation-fabric.microphone.device";
/// The device's name, as applications list it.
pub const DEVICE_NAME: &str = "Workstation Fabric Microphone";
/// The CFPlugIn factory's UUID, under `CFPlugInFactories` and `CFPlugInTypes`.
pub const FACTORY_UUID: &str = "81DD8F12-E682-4E6E-8D3D-9E0AD3A82257";
/// The factory function the plug-in exports, named in `CFPlugInFactories`.
pub const FACTORY_FUNCTION: &str = "wsf_microphone_create";
/// `kAudioServerPlugInTypeUUID`: what `coreaudiod` asks the factory for.
pub const PLUGIN_TYPE_UUID: &str = "443ABAB8-E7B3-491A-B985-BEB9187030DB";
