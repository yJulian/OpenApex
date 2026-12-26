//! `hidapi`-backed transport.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use hidapi::{HidApi, HidDevice};

use super::{InterfaceInfo, ReportSizes, Transport};
use crate::protocol::{HidReport, ReportKind};

/// Used when the OS did not report the descriptor's lengths.
const FALLBACK_SIZES: ReportSizes = ReportSizes {
    input: 65,
    output: 65,
    feature: 643,
};

/// An open HID collection.
pub struct RealTransport {
    device: HidDevice,
    sizes: ReportSizes,
}

impl RealTransport {
    pub fn open(api: &HidApi, interface: &InterfaceInfo) -> Result<Self> {
        let device = api.open_path(&interface.path).with_context(|| {
            format!(
                "cannot open {} (is it in use by another program?)",
                interface.display_name()
            )
        })?;
        Ok(Self {
            device,
            sizes: interface.sizes.unwrap_or(FALLBACK_SIZES),
        })
    }
}

/// Zero-pads a report to the length from the descriptor and rejects oversized ones, which
/// Windows would otherwise truncate silently.
fn pad(report: &HidReport, length: u16) -> Result<Vec<u8>> {
    let length = usize::from(length);
    ensure!(length > 0, "collection has no {} report", report.kind);
    ensure!(
        report.bytes.len() <= length,
        "{} report is {} bytes, the device accepts at most {length} (including report ID)",
        report.kind,
        report.bytes.len()
    );
    let mut bytes = report.bytes.clone();
    bytes.resize(length, 0);
    Ok(bytes)
}

impl Transport for RealTransport {
    fn send(&mut self, report: &HidReport) -> Result<()> {
        match report.kind {
            ReportKind::Feature => {
                let bytes = pad(report, self.sizes.feature)?;
                self.device
                    .send_feature_report(&bytes)
                    .context("sending feature report failed")
            }
            ReportKind::Output => {
                let bytes = pad(report, self.sizes.output)?;
                self.device
                    .write(&bytes)
                    .map(drop)
                    .context("sending output report failed")
            }
            ReportKind::Input => bail!("input reports cannot be sent"),
        }
    }

    fn read_input(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize> {
        let millis = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
        self.device
            .read_timeout(buffer, millis)
            .context("reading input report failed")
    }

    fn get_feature(&mut self, report_id: u8) -> Result<Vec<u8>> {
        ensure!(
            self.sizes.feature > 0,
            "collection has no {} report",
            ReportKind::Feature
        );
        let mut buffer = vec![0; usize::from(self.sizes.feature)];
        buffer[0] = report_id;
        let length = self
            .device
            .get_feature_report(&mut buffer)
            .context("reading feature report failed")?;
        buffer.truncate(length);
        Ok(buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding() {
        let report = HidReport::output(&[0x90]);
        let padded = pad(&report, 65).unwrap();
        assert_eq!((padded.len(), padded[1]), (65, 0x90));
        assert!(pad(&report, 1).is_err());
        assert!(pad(&report, 0).is_err());
    }
}
