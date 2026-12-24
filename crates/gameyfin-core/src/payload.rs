//! Classifies a download from its own bytes, since extensions are unreliable.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::error::CoreResult;
use crate::extract::ArchiveKind;
use crate::host::Host;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Payload {
    Archive(ArchiveKind),
    /// A Windows executable, almost always a setup program for a game library.
    WindowsExecutable,
    /// A `.msi`, which installs a game and is never the game itself.
    WindowsPackage,
    LinuxExecutable,
    MacExecutable,
    /// A shell script, typically a GOG/itch Linux installer.
    ShellScript,
    Unknown,
}

impl Payload {
    pub fn label(self) -> &'static str {
        match self {
            Payload::Archive(kind) => kind.label(),
            Payload::WindowsExecutable => "Windows program",
            Payload::WindowsPackage => "Windows installer package",
            Payload::LinuxExecutable => "Linux program",
            Payload::MacExecutable => "Mac program",
            Payload::ShellScript => "shell script",
            Payload::Unknown => "file of an unknown type",
        }
    }

    pub fn is_windows(self) -> bool {
        matches!(self, Payload::WindowsExecutable | Payload::WindowsPackage)
    }

    pub fn is_archive(self) -> bool {
        matches!(self, Payload::Archive(_))
    }
}

pub fn classify(path: &Path) -> CoreResult<Payload> {
    let mut file = File::open(path)?;
    if let Some(kind) = crate::extract::mac_container(&mut file)? {
        return Ok(Payload::Archive(kind));
    }
    let mut head = [0u8; 8];
    let read = file.read(&mut head)?;

    // A disc has its identifier deep in the file. First, as a boot sector can be anything.
    if crate::extract::is_disc_image(&mut file)? {
        return Ok(Payload::Archive(ArchiveKind::DiscImage));
    }

    let payload = classify_head(&head[..read]);
    if payload != Payload::Unknown {
        return Ok(payload);
    }
    if crate::executable::is_msi_package(path) {
        return Ok(Payload::WindowsPackage);
    }

    // An uncompressed tar needs a seek to recognise, so it is checked last.
    match crate::extract::detect(path)? {
        ArchiveKind::None => Ok(Payload::Unknown),
        kind => Ok(Payload::Archive(kind)),
    }
}

fn classify_head(head: &[u8]) -> Payload {
    // The unpacker's own detector, so "Extract" is only offered for what will extract.
    let archive = crate::extract::detect_bytes(head);
    if archive != ArchiveKind::None {
        return Payload::Archive(archive);
    }
    // A shebang is checked before ELF because a script can be anything underneath.
    if head.starts_with(b"#!") {
        return Payload::ShellScript;
    }
    if head.starts_with(&[0x7F, b'E', b'L', b'F']) {
        return Payload::LinuxExecutable;
    }
    if crate::mac::is_mach_o(head) {
        return Payload::MacExecutable;
    }
    // DOS/PE header. Self-extracting archives too, so those are run, not unpacked.
    if head.starts_with(b"MZ") {
        return Payload::WindowsExecutable;
    }
    Payload::Unknown
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMethod {
    Extract,
    /// Run a Windows installer natively (Windows only).
    RunWindowsInstaller,
    /// Run a Windows installer through Proton (Linux).
    RunWindowsInstallerViaProton,
    /// Copy the file into place and mark it executable.
    CopyExecutable,
}

impl InstallMethod {
    pub fn key(self) -> &'static str {
        match self {
            InstallMethod::Extract => "extract",
            InstallMethod::RunWindowsInstaller => "run-installer",
            InstallMethod::RunWindowsInstallerViaProton => "run-installer-proton",
            InstallMethod::CopyExecutable => "copy-executable",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        [
            InstallMethod::Extract,
            InstallMethod::RunWindowsInstaller,
            InstallMethod::RunWindowsInstallerViaProton,
            InstallMethod::CopyExecutable,
        ]
        .into_iter()
        .find(|method| method.key() == key)
    }

    /// Whether this starts a setup wizard, which needs to be told the install path.
    pub fn is_interactive(self) -> bool {
        matches!(
            self,
            InstallMethod::RunWindowsInstaller | InstallMethod::RunWindowsInstallerViaProton
        )
    }
}

/// The install methods that make sense for a payload on this platform, best first.
pub fn methods_for(payload: Payload, host: Host) -> Vec<InstallMethod> {
    let installer = match host {
        Host::Windows => InstallMethod::RunWindowsInstaller,
        _ => InstallMethod::RunWindowsInstallerViaProton,
    };
    match payload {
        Payload::Archive(_) => vec![InstallMethod::Extract],
        // Most downloaded `.exe` files are installers, but plenty are the game itself.
        _ if payload.is_windows() && !host.runs_windows_programs() => Vec::new(),
        Payload::WindowsExecutable => vec![installer, InstallMethod::CopyExecutable],
        Payload::WindowsPackage => vec![installer],
        Payload::LinuxExecutable if host == Host::Linux => vec![InstallMethod::CopyExecutable],
        Payload::MacExecutable if host == Host::Mac => vec![InstallMethod::CopyExecutable],
        Payload::ShellScript if host != Host::Windows => vec![InstallMethod::CopyExecutable],
        // Offering nothing is clearer than offering something that will fail.
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_head_recognises_each_payload() {
        use ArchiveKind::*;
        for (head, expected) in [
            (b"PK\x03\x04ab".as_slice(), Payload::Archive(Zip)),
            (
                &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C],
                Payload::Archive(SevenZip),
            ),
            (b"Rar!\x1a\x07\x00", Payload::Archive(Rar)),
            // A game arriving as an installer, not an archive.
            (b"MZ\x90\x00", Payload::WindowsExecutable),
            (&[0x7F, b'E', b'L', b'F', 2], Payload::LinuxExecutable),
            (
                &[0xCF, 0xFA, 0xED, 0xFE, 12, 0, 0, 1],
                Payload::MacExecutable,
            ),
            (
                &[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 2],
                Payload::MacExecutable,
            ),
            // A Java class, which starts like a Mac program for several processors.
            (&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 61], Payload::Unknown),
            (b"#!/bin/sh", Payload::ShellScript),
            // A shebang means an interpreter runs the file whatever follows it.
            (b"#!/bin/bash\x7FELF", Payload::ShellScript),
            (b"random!", Payload::Unknown),
            (b"", Payload::Unknown),
        ] {
            assert_eq!(classify_head(head), expected, "{head:?}");
        }
    }

    #[test]
    fn an_installer_package_is_recognised_and_only_offers_to_run() {
        let dir = std::env::temp_dir().join(format!("gameyfin-msi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (package, document) = (dir.join("Game.MSI"), dir.join("manual.doc"));
        for file in [&package, &document] {
            let mut bytes = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
            bytes.resize(1024, 0);
            std::fs::write(file, bytes).unwrap();
        }
        assert_eq!(classify(&package).unwrap(), Payload::WindowsPackage);
        assert_eq!(classify(&document).unwrap(), Payload::Unknown);
        assert!(crate::looks_like_windows_program(&package));
        assert_eq!(
            methods_for(Payload::WindowsPackage, Host::Windows),
            [InstallMethod::RunWindowsInstaller]
        );
        assert_eq!(
            methods_for(Payload::WindowsPackage, Host::Linux),
            [InstallMethod::RunWindowsInstallerViaProton]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn each_payload_offers_the_right_install_methods() {
        use InstallMethod::*;
        // A Windows installer runs natively on Windows, and a program of one system on no other.
        use Host::{Linux, Mac, Windows};
        for (payload, host, expected) in [
            (Payload::Archive(ArchiveKind::Zip), Linux, vec![Extract]),
            (
                Payload::WindowsExecutable,
                Windows,
                vec![RunWindowsInstaller, CopyExecutable],
            ),
            (
                Payload::WindowsExecutable,
                Linux,
                vec![RunWindowsInstallerViaProton, CopyExecutable],
            ),
            (Payload::LinuxExecutable, Windows, vec![]),
            (Payload::LinuxExecutable, Linux, vec![CopyExecutable]),
            (
                Payload::Archive(ArchiveKind::DiscImage),
                Windows,
                vec![Extract],
            ),
            (Payload::Unknown, Linux, vec![]),
            (Payload::WindowsExecutable, Mac, vec![]),
            (Payload::WindowsPackage, Mac, vec![]),
            (Payload::LinuxExecutable, Mac, vec![]),
            (Payload::MacExecutable, Mac, vec![CopyExecutable]),
            (Payload::MacExecutable, Linux, vec![]),
        ] {
            assert_eq!(
                methods_for(payload, host),
                expected,
                "{payload:?} on {host:?}"
            );
        }
    }

    #[test]
    fn installer_methods_are_interactive() {
        assert!(InstallMethod::RunWindowsInstaller.is_interactive());
        assert!(InstallMethod::RunWindowsInstallerViaProton.is_interactive());
        assert!(!InstallMethod::Extract.is_interactive());
    }

    #[test]
    fn method_keys_round_trip() {
        for method in [
            InstallMethod::Extract,
            InstallMethod::RunWindowsInstaller,
            InstallMethod::RunWindowsInstallerViaProton,
            InstallMethod::CopyExecutable,
        ] {
            assert_eq!(InstallMethod::from_key(method.key()), Some(method));
        }
        assert_eq!(InstallMethod::from_key("nonsense"), None);
    }

    /// An image whose volume descriptors, from sector 16, carry these identifiers.
    fn disc(descriptors: &[&[u8; 5]]) -> Vec<u8> {
        let mut data = vec![0u8; 0x8000 + 2048 * (descriptors.len() + 1)];
        for (i, id) in descriptors.iter().enumerate() {
            let at = 0x8000 + 2048 * i + 1;
            data[at..at + 5].copy_from_slice(*id);
        }
        data
    }

    #[test]
    fn detects_iso_and_udf_images_without_an_extension() {
        let dir = std::env::temp_dir().join(format!("gameyfin-iso-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Chained Beasts");
        let disc_image = Payload::Archive(ArchiveKind::DiscImage);

        for (data, expected) in [
            (disc(&[b"CD001", b"CD001"]), disc_image),
            // A pure UDF disc has no `CD001` at all, as a DVD burnt from Windows often is.
            (disc(&[b"BEA01", b"NSR02", b"TEA01"]), disc_image),
            (disc(&[b"BEA01", b"NSR03", b"TEA01"]), disc_image),
            (
                disc(&[b"CD001", b"CD001", b"BEA01", b"NSR03", b"TEA01"]),
                disc_image,
            ),
            (disc(&[b"XXXXX"]), Payload::Unknown),
            // Too short to reach the descriptors.
            (vec![0u8; 0x8003], Payload::Unknown),
        ] {
            std::fs::write(&path, &data).unwrap();
            assert_eq!(classify(&path).unwrap(), expected);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
