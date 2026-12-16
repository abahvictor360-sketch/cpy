//! LAN discovery over mDNS (`_cpy._tcp.local.`).

use crate::state::{AppState, Discovered};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::sync::Arc;

const SERVICE_TYPE: &str = "_cpy._tcp.local.";

pub fn start(state: Arc<AppState>, port: u16) -> anyhow::Result<ServiceDaemon> {
    let mdns = ServiceDaemon::new()?;
    let id = state.identity.public_key.clone();
    let instance = format!("cpy-{}", &id[..16]);
    let host = format!("cpy-{}.local.", &id[..16]);
    let props = [("id", id.as_str()), ("name", state.identity.name.as_str())];
    let info = ServiceInfo::new(SERVICE_TYPE, &instance, &host, "", port, &props[..])?.enable_addr_auto();
    mdns.register(info)?;

    let rx = mdns.browse(SERVICE_TYPE)?;
    std::thread::spawn(move || {
        while let Ok(event) = rx.recv() {
            match event {
                ServiceEvent::ServiceResolved(info) => {
                    let Some(peer_id) = info.get_property_val_str("id").map(str::to_string) else { continue };
                    if peer_id == id {
                        continue;
                    }
                    let name = info.get_property_val_str("name").unwrap_or("Unknown device").to_string();
                    let addrs = info.get_addresses().iter().copied().collect();
                    state.upsert_discovered(Discovered {
                        id: peer_id,
                        name,
                        addrs,
                        port: info.get_port(),
                        fullname: info.get_fullname().to_string(),
                    });
                }
                ServiceEvent::ServiceRemoved(_, fullname) => state.remove_discovered_by_fullname(&fullname),
                _ => {}
            }
        }
    });
    Ok(mdns)
}
