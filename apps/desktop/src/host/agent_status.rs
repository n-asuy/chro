//! Running the bundled CLI's skill installer: process work the shell's
//! agent status reaches through `Lifecycle::{ProbeSkills, InstallSkills}`.

use shell::agent_status::{parse_skill_report, SkillReport};

pub fn run_skill_install(dry_run: bool) -> Result<SkillReport, String> {
    let launcher =
        crate::cli_registration::cli_launcher_path().ok_or("the bundled chro CLI was not found")?;
    let mut command = process::std_command(launcher);
    command.args(["skill", "install", "--json"]);
    if dry_run {
        command.arg("--dry-run");
    }
    let output = command.output().map_err(|e| e.to_string())?;
    let report = parse_skill_report(&output.stdout)?;
    if report.dry_run != dry_run {
        return Err("chro skill install failed".into());
    }
    Ok(report)
}
