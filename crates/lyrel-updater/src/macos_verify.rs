//! macOS bundle layout and Next helper (`lyrel-runtime`, `lyrel-holder`)
//! code-signing verification policy.
//!
//! Kept platform-independent so the presence and signature-posture checks
//! execute in unit tests on Windows/Linux as well as macOS, while `macos.rs`
//! binds the verification hooks to `/usr/bin/codesign`.

use std::path::{Path, PathBuf};

/// Next helper binaries that must be present and validly code-signed inside
/// `Contents/MacOS/` of every macOS update bundle before switching.
pub(crate) const NEXT_HELPER_BINARIES: [&str; 2] = ["lyrel-runtime", "lyrel-holder"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SigningIdentity {
    pub identifier: String,
    pub team_identifier: Option<String>,
    pub requirement: String,
    pub ad_hoc: bool,
}

/// `codesign` prints synthesized ad-hoc requirements as `# designated =>`
/// and embedded requirements as `designated =>`, on either output stream.
pub(crate) fn designated_requirement(stdout: &str, stderr: &str) -> Option<String> {
    [stdout, stderr]
        .into_iter()
        .flat_map(str::lines)
        .find_map(|line| {
            line.strip_prefix("# ")
                .unwrap_or(line)
                .strip_prefix("designated => ")
                .filter(|requirement| !requirement.is_empty())
                .map(str::to_string)
        })
}

/// Parses `codesign -d --verbose=4 -r-` output into a [`SigningIdentity`].
pub(crate) fn parse_signing_identity(
    stdout: &str,
    stderr: &str,
) -> Result<SigningIdentity, String> {
    let mut lines = stdout.lines().chain(stderr.lines());
    let identifier = lines
        .clone()
        .find_map(|line| line.strip_prefix("Identifier="))
        .filter(|identifier| !identifier.is_empty())
        .ok_or_else(|| "codesign did not report a code-signing identifier".to_string())?;
    let team_identifier = lines
        .clone()
        .find_map(|line| line.strip_prefix("TeamIdentifier="))
        .filter(|team| !team.is_empty() && *team != "not set")
        .map(str::to_string);
    let requirement = designated_requirement(stdout, stderr)
        .ok_or_else(|| "codesign did not report a designated requirement".to_string())?;
    Ok(SigningIdentity {
        identifier: identifier.to_string(),
        team_identifier,
        requirement,
        ad_hoc: lines.any(|line| line == "Signature=adhoc"),
    })
}

/// Verifies that the staged macOS `.app` bundle contains `lyrel-app`,
/// `lyrel-updater`, `lyrel-runtime`, and `lyrel-holder` under `Contents/MacOS`.
pub(crate) fn verify_bundle_layout(
    replacement: &Path,
) -> Result<Vec<(&'static str, PathBuf)>, String> {
    let executable = replacement.join("Contents/MacOS/lyrel-app");
    let updater = replacement.join("Contents/MacOS/lyrel-updater");
    if !replacement.is_dir() || !executable.is_file() || !updater.is_file() {
        return Err(
            "the staged bundle is missing lyrel-app or lyrel-updater under Contents/MacOS"
                .to_string(),
        );
    }
    let mut helpers = Vec::with_capacity(NEXT_HELPER_BINARIES.len());
    for helper in NEXT_HELPER_BINARIES {
        let path = replacement.join("Contents/MacOS").join(helper);
        if !path.is_file() {
            return Err(format!(
                "the staged bundle is missing {helper} under Contents/MacOS"
            ));
        }
        helpers.push((helper, path));
    }
    Ok(helpers)
}

/// Verifies the outer bundle signature, outer identity/requirement, and the
/// explicit `codesign` validity & signing posture of every bundled Next helper
/// (`Contents/MacOS/lyrel-runtime` and `Contents/MacOS/lyrel-holder`).
pub(crate) fn verify_signatures_with(
    current: &Path,
    replacement: &Path,
    helpers: &[(&'static str, PathBuf)],
    mut verify_bundle: impl FnMut(&Path) -> Result<(), String>,
    mut verify_bundle_requirement: impl FnMut(&Path, &str) -> Result<(), String>,
    mut verify_helper: impl FnMut(&str, &Path) -> Result<(), String>,
    mut read_identity: impl FnMut(&Path) -> Result<SigningIdentity, String>,
) -> Result<(), String> {
    verify_bundle(replacement)?;
    let current_identity = read_identity(current)?;
    let replacement_identity = read_identity(replacement)?;
    if current_identity.identifier != replacement_identity.identifier {
        return Err(format!(
            "the staged app has a different code-signing identifier: current {:?}, staged {:?}",
            current_identity.identifier, replacement_identity.identifier
        ));
    }
    if current_identity.ad_hoc {
        if !replacement_identity.ad_hoc {
            return Err("the staged app has a different code-signing posture".to_string());
        }
    } else {
        if replacement_identity.ad_hoc {
            return Err(
                "the staged ad-hoc app cannot satisfy the current app's code-signing requirement"
                    .to_string(),
            );
        }
        verify_bundle_requirement(replacement, &current_identity.requirement)?;
    }

    for (helper_name, helper_path) in helpers {
        verify_helper(helper_name, helper_path)?;
        let helper_identity = read_identity(helper_path)?;
        verify_helper_posture(helper_name, &current_identity, &helper_identity)?;
    }
    Ok(())
}

fn verify_helper_posture(
    helper_name: &str,
    current: &SigningIdentity,
    helper: &SigningIdentity,
) -> Result<(), String> {
    if current.ad_hoc {
        if !helper.ad_hoc {
            return Err(format!(
                "staged {helper_name} has a different code-signing posture"
            ));
        }
        return Ok(());
    }
    if helper.ad_hoc {
        return Err(format!(
            "staged ad-hoc {helper_name} cannot satisfy the current app's code-signing requirement"
        ));
    }
    if let Some(expected_team) = current.team_identifier.as_deref()
        && helper.team_identifier.as_deref() != Some(expected_team)
    {
        return Err(format!(
            "staged {helper_name} has a different code-signing team: current {:?}, staged {:?}",
            current.team_identifier, helper.team_identifier
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_bundle_binaries(bundle: &Path, names: &[&str]) {
        let macos_dir = bundle.join("Contents/MacOS");
        fs::create_dir_all(&macos_dir).unwrap();
        for name in names {
            fs::write(macos_dir.join(name), b"macho").unwrap();
        }
    }

    fn cert_identity(id: &str, team: &str) -> SigningIdentity {
        SigningIdentity {
            identifier: id.to_string(),
            team_identifier: Some(team.to_string()),
            requirement: format!(r#"identifier "{id}" and anchor apple generic"#),
            ad_hoc: false,
        }
    }

    fn ad_hoc_identity(id: &str) -> SigningIdentity {
        SigningIdentity {
            identifier: id.to_string(),
            team_identifier: None,
            requirement: format!(r#"cdhash H"deadbeef" and identifier "{id}""#),
            ad_hoc: true,
        }
    }

    #[test]
    fn bundle_layout_requires_lyrel_runtime_and_lyrel_holder() {
        let root = tempfile::tempdir().unwrap();

        let missing_runtime = root.path().join("missing-runtime.app");
        write_bundle_binaries(
            &missing_runtime,
            &["lyrel-app", "lyrel-updater", "lyrel-holder"],
        );
        let err = verify_bundle_layout(&missing_runtime).unwrap_err();
        assert!(
            err.contains("missing lyrel-runtime under Contents/MacOS"),
            "{err}"
        );

        let missing_holder = root.path().join("missing-holder.app");
        write_bundle_binaries(
            &missing_holder,
            &["lyrel-app", "lyrel-updater", "lyrel-runtime"],
        );
        let err = verify_bundle_layout(&missing_holder).unwrap_err();
        assert!(
            err.contains("missing lyrel-holder under Contents/MacOS"),
            "{err}"
        );

        let complete = root.path().join("complete.app");
        write_bundle_binaries(
            &complete,
            &[
                "lyrel-app",
                "lyrel-updater",
                "lyrel-runtime",
                "lyrel-holder",
            ],
        );
        let helpers = verify_bundle_layout(&complete).unwrap();
        assert_eq!(helpers.len(), 2);
        assert_eq!(helpers[0].0, "lyrel-runtime");
        assert_eq!(helpers[1].0, "lyrel-holder");
    }

    #[test]
    fn verifies_codesign_and_team_posture_for_runtime_and_holder() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("current.app");
        let replacement = root.path().join("replacement.app");
        write_bundle_binaries(
            &replacement,
            &[
                "lyrel-app",
                "lyrel-updater",
                "lyrel-runtime",
                "lyrel-holder",
            ],
        );
        let helpers = verify_bundle_layout(&replacement).unwrap();

        let mut verified_helpers = Vec::new();
        verify_signatures_with(
            &current,
            &replacement,
            &helpers,
            |_| Ok(()),
            |_, _| Ok(()),
            |name, _| {
                verified_helpers.push(name.to_string());
                Ok(())
            },
            |path| {
                if path == current || path == replacement {
                    Ok(cert_identity("io.github.dlivxpr.lyrel", "TEAM123456"))
                } else {
                    Ok(cert_identity("lyrel-helper", "TEAM123456"))
                }
            },
        )
        .unwrap();
        assert_eq!(verified_helpers, vec!["lyrel-runtime", "lyrel-holder"]);
    }

    #[test]
    fn rejects_unsigned_or_mismatched_helper_signatures() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("current.app");
        let replacement = root.path().join("replacement.app");
        write_bundle_binaries(
            &replacement,
            &[
                "lyrel-app",
                "lyrel-updater",
                "lyrel-runtime",
                "lyrel-holder",
            ],
        );
        let helpers = verify_bundle_layout(&replacement).unwrap();

        // Failing codesign --verify on lyrel-holder rejects the update.
        let err = verify_signatures_with(
            &current,
            &replacement,
            &helpers,
            |_| Ok(()),
            |_, _| Ok(()),
            |name, _| {
                if name == "lyrel-holder" {
                    Err("verifying staged lyrel-holder code signature: invalid signature".into())
                } else {
                    Ok(())
                }
            },
            |_| Ok(ad_hoc_identity("io.github.dlivxpr.lyrel")),
        )
        .unwrap_err();
        assert!(err.contains("lyrel-holder"), "{err}");

        // Ad-hoc helper inside a certificate-signed app is rejected.
        let err = verify_signatures_with(
            &current,
            &replacement,
            &helpers,
            |_| Ok(()),
            |_, _| Ok(()),
            |_, _| Ok(()),
            |path| {
                if path == current || path == replacement {
                    Ok(cert_identity("io.github.dlivxpr.lyrel", "TEAM123456"))
                } else if path.ends_with("lyrel-runtime") {
                    Ok(ad_hoc_identity("lyrel-runtime"))
                } else {
                    Ok(cert_identity("lyrel-holder", "TEAM123456"))
                }
            },
        )
        .unwrap_err();
        assert!(err.contains("ad-hoc lyrel-runtime"), "{err}");

        // Different TeamIdentifier on lyrel-holder is rejected.
        let err = verify_signatures_with(
            &current,
            &replacement,
            &helpers,
            |_| Ok(()),
            |_, _| Ok(()),
            |_, _| Ok(()),
            |path| {
                if path == current || path == replacement {
                    Ok(cert_identity("io.github.dlivxpr.lyrel", "TEAM123456"))
                } else if path.ends_with("lyrel-holder") {
                    Ok(cert_identity("lyrel-holder", "OTHERTEAM"))
                } else {
                    Ok(cert_identity("lyrel-runtime", "TEAM123456"))
                }
            },
        )
        .unwrap_err();
        assert!(err.contains("different code-signing team"), "{err}");
    }

    #[test]
    fn parses_team_identifier_and_ad_hoc_from_codesign_output() {
        let cert = parse_signing_identity(
            "designated => identifier \"io.github.dlivxpr.lyrel\" and anchor apple generic",
            "Identifier=io.github.dlivxpr.lyrel\nTeamIdentifier=ABCDE12345\n",
        )
        .unwrap();
        assert_eq!(cert.identifier, "io.github.dlivxpr.lyrel");
        assert_eq!(cert.team_identifier.as_deref(), Some("ABCDE12345"));
        assert!(!cert.ad_hoc);

        let ad_hoc = parse_signing_identity(
            "# designated => cdhash H\"0123\"",
            "Identifier=lyrel-runtime\nTeamIdentifier=not set\nSignature=adhoc\n",
        )
        .unwrap();
        assert_eq!(ad_hoc.identifier, "lyrel-runtime");
        assert_eq!(ad_hoc.team_identifier, None);
        assert!(ad_hoc.ad_hoc);
    }
}
