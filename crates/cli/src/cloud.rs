//! Optional instance lifecycle client. Configuration and keychain credentials
//! are shared with the desktop; multiple sessions never imply a default server.
use crate::args::CloudCommand;
use local_runtime::cloud::{self, CloudClient};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

pub fn run(command: &CloudCommand) -> anyhow::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            if matches!(command, CloudCommand::Login) {
                cloud::sign_in().await?;
                println!("Signed in to Cloud. Credentials saved in the OS keychain.");
                return Ok(());
            }
            let client = CloudClient::connect().await?;
            let value: Value = match command {
                CloudCommand::Login => unreachable!(),
                CloudCommand::Up { session_id } => {
                    serde_json::to_value(client.instance(&session_id.to_string()).await?)?
                }
                CloudCommand::Status => {
                    json!({"instance": client.vm_summary().await?})
                }
                CloudCommand::Down { instance_id } | CloudCommand::Destroy { instance_id } => {
                    let vm = client
                        .vm_summary()
                        .await?
                        .filter(|vm| vm.id == *instance_id)
                        .ok_or_else(|| anyhow::anyhow!("No matching Cloud VM"))?;
                    let destroy = matches!(command, CloudCommand::Destroy { .. });
                    confirm(&vm, destroy, io::stdin().lock(), io::stderr().lock())?;
                    if destroy {
                        client.reset_vm(instance_id, vm.revision).await?;
                        json!({"destroying": instance_id})
                    } else {
                        serde_json::to_value(client.sleep_vm(instance_id, vm.revision).await?)?
                    }
                }
            };
            println!("{}", serde_json::to_string_pretty(&value)?);
            Ok(())
        })
}

fn confirm(
    vm: &cloud::Instance,
    destroy: bool,
    mut input: impl BufRead,
    mut output: impl Write,
) -> anyhow::Result<()> {
    writeln!(output, "Cloud VM {} (revision {})", vm.id, vm.revision)?;
    writeln!(
        output,
        "All sessions on this VM are affected: {}",
        json!(vm.session_ids)
    )?;
    let action = if destroy {
        writeln!(
            output,
            "Permanently delete the VM, its disk, and all agent logins."
        )?;
        "destroy"
    } else {
        writeln!(
            output,
            "Stop the VM for every session, keeping the disk and agent logins."
        )?;
        "sleep"
    };
    write!(output, "Type {action} to confirm: ")?;
    output.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    anyhow::ensure!(line.trim() == action, "Cancelled");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_covers_every_session_and_the_requested_action() {
        let vm = serde_json::from_value(
            json!({"id":"vm","state":"sleeping","revision":12,"session_ids":["one","two"]}),
        )
        .unwrap();
        let mut prompt = Vec::new();
        assert!(confirm(&vm, true, "sleep".as_bytes(), &mut prompt).is_err());
        let prompt = String::from_utf8(prompt).unwrap();
        assert!(prompt.contains("one") && prompt.contains("two") && prompt.contains("12"));
        assert!(confirm(&vm, false, "".as_bytes(), io::sink()).is_err());
        confirm(&vm, true, "destroy\n".as_bytes(), io::sink()).unwrap();
    }
}
