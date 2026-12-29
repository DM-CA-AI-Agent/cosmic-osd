// SPDX-License-Identifier: GPL-3.0-only

//! What the OSD can be asked to do, and the ways it ends a session.

use std::fmt;
use std::str::FromStr;

use cosmic_login1_zbus::manager::ManagerProxy;
use serde::{Deserialize, Serialize};
use zbus::Connection;

/// A request, given on the command line or by a later launch. A later launch
/// forwards it as JSON, the format the rest of COSMIC already sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::Subcommand)]
pub enum OsdTask {
    #[clap(about = "Display external display toggle indicator")]
    Display,
    #[clap(about = "Show numbers on all displays for identification")]
    IdentifyDisplays,
    #[clap(about = "Dismiss display identification numbers")]
    DismissDisplayIdentifiers,
    #[clap(about = "Toggle the on screen display and start the log out timer")]
    LogOut,
    #[clap(about = "Toggle the on screen display and start the restart timer")]
    Restart,
    #[clap(about = "Toggle the on screen display and start the shutdown timer")]
    Shutdown,
    #[clap(about = "Display touchpad toggle indicator")]
    Touchpad,
    #[clap(about = "Toggle the on screen display and start the restart to bios timer")]
    EnterBios,
    ConfirmHeadphones {
        #[arg(long)]
        device: u32,
        #[clap(skip)]
        selected_headset: bool,
    },
}

impl fmt::Display for OsdTask {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let json = serde_json::to_string(self).map_err(|_| fmt::Error)?;
        f.write_str(&json)
    }
}

impl FromStr for OsdTask {
    type Err = serde_json::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(s)
    }
}

pub async fn restart(to_firmware_setup: bool) -> zbus::Result<()> {
    let connection = Connection::system().await?;
    let manager = ManagerProxy::new(&connection).await?;
    if let Err(error) = manager
        .set_reboot_to_firmware_setup(to_firmware_setup)
        .await
        && to_firmware_setup
    {
        // Restarting now would land in the system, not in the firmware.
        return Err(error);
    }
    manager.reboot(true).await
}

pub async fn shut_down() -> zbus::Result<()> {
    let connection = Connection::system().await?;
    ManagerProxy::new(&connection).await?.power_off(true).await
}

pub async fn log_out() -> zbus::Result<()> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
    let connection = Connection::session().await?;
    if desktop.as_deref().map(str::trim) == Some("pop:GNOME") {
        SessionManagerProxy::new(&connection).await?.logout(0).await
    } else {
        CosmicSessionProxy::new(&connection).await?.exit().await
    }
}

#[zbus::proxy(interface = "org.gnome.SessionManager", assume_defaults = true)]
trait SessionManager {
    fn logout(&self, mode: u32) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "com.system76.CosmicSession",
    default_service = "com.system76.CosmicSession",
    default_path = "/com/system76/CosmicSession"
)]
trait CosmicSession {
    fn exit(&self) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_keep_the_wire_format_other_components_send() {
        assert_eq!(OsdTask::LogOut.to_string(), "\"LogOut\"");
        let headphones = OsdTask::ConfirmHeadphones {
            device: 7,
            selected_headset: false,
        };
        assert_eq!(
            headphones.to_string().parse::<OsdTask>().unwrap(),
            headphones
        );
        assert!("rm -rf".parse::<OsdTask>().is_err());
    }
}
