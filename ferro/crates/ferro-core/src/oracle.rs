use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WasmExpectedRow {
    pub workload: String,
    pub payload_checksum: u64,
    pub fixture_bytes: u64,
}

#[derive(Clone, Debug, Default)]
pub struct BloodOracle {
    pub bvr_sums: BTreeMap<String, u64>,
    pub wasm_expected: BTreeMap<String, WasmExpectedRow>,
}

impl BloodOracle {
    pub fn load_from_blood_root(blood_root: &Path) -> io::Result<Self> {
        let sums_path = blood_root.join("bench/bvr/sums.tsv");
        let wasm_path = blood_root.join("bench/wasm/expected.tsv");

        let sums_text = fs::read_to_string(&sums_path)?;
        let mut bvr_sums = BTreeMap::new();
        for raw_line in sums_text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let name = parts
                .next()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing bvr row name"))?;
            let checksum_str = parts.next().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "missing bvr checksum")
            })?;
            let checksum = checksum_str.parse::<u64>().map_err(|e| {
                io::Error::new(io::ErrorKind::InvalidData, format!("invalid u64 checksum: {e}"))
            })?;
            bvr_sums.insert(name.to_owned(), checksum);
        }

        let wasm_text = fs::read_to_string(&wasm_path)?;
        let mut wasm_expected = BTreeMap::new();
        for raw_line in wasm_text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let workload = parts
                .next()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing wasm workload"))?
                .to_owned();
            let payload_checksum = parts
                .next()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing wasm checksum"))?
                .parse::<u64>()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            let fixture_bytes = parts
                .next()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing fixture bytes"))?
                .parse::<u64>()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            wasm_expected.insert(
                workload.clone(),
                WasmExpectedRow {
                    workload,
                    payload_checksum,
                    fixture_bytes,
                },
            );
        }

        Ok(Self {
            bvr_sums,
            wasm_expected,
        })
    }

    pub fn verify_bvr_checksum(&self, row: &str, actual: u64) -> Result<(), String> {
        let Some(&expected) = self.bvr_sums.get(row) else {
            return Err(format!("unknown bvr oracle row `{row}`"));
        };
        if actual == expected {
            Ok(())
        } else {
            Err(format!(
                "bvr parity failure on `{row}`: actual={actual}, expected={expected}"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn loads_all_41_bvr_and_6_wasm_golden_oracles_from_readonly_blood_tree() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let blood_root = manifest_dir.join("../../../blood");
        let oracle = BloodOracle::load_from_blood_root(&blood_root)
            .expect("must load frozen blood oracle tables");
        assert_eq!(oracle.bvr_sums.len(), 41);
        assert_eq!(oracle.wasm_expected.len(), 6);
        assert!(oracle
            .verify_bvr_checksum("vec_sum_i64", 4_345_562_413_545_316_847)
            .is_ok());
        assert!(oracle
            .verify_bvr_checksum("service_dispatch", 1_238_993_384_745_835_304)
            .is_ok());
    }
}
