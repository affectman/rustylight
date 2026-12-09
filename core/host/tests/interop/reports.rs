//! A paired device hands the host its session reports over HTTPS, outside a stream
//! (`CLIENT_REPORTS`). The host keeps what it validated; a host that does not offer it
//! leaves the report with the device.
use anyhow::{Context, Result, ensure};
use rustylight_app::{Client, ReportDelivery};
use rustyshine_protocol::{extensions as host_ext, server::ProtocolServer};
use std::sync::{Arc, Mutex};

const REPORT: &[u8] = b"{\"type\":\"header\",\"schema_version\":1,\"os\":\"android\"}\n{\"type\":\"summary\",\"elapsed_s\":1.0}\n";

pub fn run(host: &ProtocolServer, client: &mut Client, address: &str) -> Result<()> {
    let id = client
        .host_id(address)
        .context("the paired host has no id")?;
    let kept = Arc::new(Mutex::new(Vec::<(String, Vec<u8>)>::new()));
    host.set_report_handler({
        let kept = kept.clone();
        move |owner, report| {
            kept.lock().unwrap().push((owner.to_owned(), report.to_vec()));
            Ok(())
        }
    });
    host.set_extensions(0);
    ensure!(
        client.send_report(&id, REPORT)? == ReportDelivery::Unsupported,
        "a host that does not offer reports took one"
    );
    host.set_extensions(host_ext::CLIENT_REPORTS);
    ensure!(client.send_report(&id, REPORT)? == ReportDelivery::Sent);
    {
        let kept = kept.lock().unwrap();
        ensure!(
            kept.len() == 1 && kept[0].1 == REPORT && host.clients().contains(&kept[0].0),
            "the host kept something else than the report of the paired device"
        );
    }
    let refused = client
        .send_report(&id, b"not a report")
        .err()
        .context("the host took a file that is not a report")?;
    ensure!(
        format!("{refused:#}").contains("not JSON"),
        "unexpected refusal: {refused:#}"
    );
    ensure!(
        client.send_report("another-computer", REPORT).is_err(),
        "a report went to a computer that is not saved"
    );
    ensure!(kept.lock().unwrap().len() == 1);
    host.set_extensions(0);
    println!(
        "Verified session reports: kept by a host that offers them, refused content, and left with the device by a host that does not."
    );
    Ok(())
}
