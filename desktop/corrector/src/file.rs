//! Reads the model file that `export.py` writes. Its head describes the format.

/// The first bytes of a model file, with the version of the format.
const MAGIC: &[u8; 8] = b"TDTFIX01";

/// The rest of a file. Each read checks the length first, so a wrong size in the file can
/// never ask for more memory than the file itself has.
#[derive(Debug)]
pub struct Reader<'file> {
    data: &'file [u8],
}

impl<'file> Reader<'file> {
    /// Checks the magic bytes and the checksum.
    pub fn new(file: &'file [u8]) -> Result<Self, String> {
        let data = file
            .strip_prefix(MAGIC)
            .ok_or("not a corrector model, or one of another version")?;
        let (data, sum) = data
            .split_last_chunk::<8>()
            .ok_or("the model file is too short")?;
        if checksum(&file[..file.len() - 8]) != u64::from_le_bytes(*sum) {
            return Err("the model file is damaged: the checksum is wrong".into());
        }
        Ok(Self { data })
    }

    /// The next `count` bytes.
    pub fn bytes(&mut self, count: usize) -> Result<&'file [u8], String> {
        let (now, rest) = self
            .data
            .split_at_checked(count)
            .ok_or("the model file is too short")?;
        self.data = rest;
        Ok(now)
    }

    /// The next `count` values of four bytes.
    fn words(
        &mut self,
        count: usize,
    ) -> Result<impl ExactSizeIterator<Item = [u8; 4]> + 'file, String> {
        let bytes = count
            .checked_mul(4)
            .ok_or("a size in the model file is too large")?;
        Ok(self.bytes(bytes)?.as_chunks::<4>().0.iter().copied())
    }

    /// One number that must be in `allowed`.
    pub fn size(
        &mut self,
        name: &str,
        allowed: std::ops::RangeInclusive<u32>,
    ) -> Result<usize, String> {
        let value = self.numbers::<1>(1)?[0][0];
        if !allowed.contains(&value) {
            return Err(format!("the model file has {name} = {value}"));
        }
        Ok(value as usize)
    }

    /// `count` rows of `N` numbers.
    pub fn numbers<const N: usize>(&mut self, count: usize) -> Result<Vec<[u32; N]>, String> {
        let all = count
            .checked_mul(N)
            .ok_or("a size in the model file is too large")?;
        let all: Vec<u32> = self.words(all)?.map(u32::from_le_bytes).collect();
        Ok(all.as_chunks::<N>().0.to_vec())
    }

    /// `count` finite f32.
    pub fn floats(&mut self, count: usize) -> Result<Vec<f32>, String> {
        let values: Vec<f32> = self.words(count)?.map(f32::from_le_bytes).collect();
        if values.iter().all(|value| value.is_finite()) {
            Ok(values)
        } else {
            Err("the model file has a weight that is not a number".into())
        }
    }

    /// Fails when something is left.
    pub fn end(&self) -> Result<(), String> {
        if self.data.is_empty() {
            Ok(())
        } else {
            Err("the model file is too long".into())
        }
    }
}

/// FNV-1a over words of eight bytes, the last one filled with zeros.
fn checksum(data: &[u8]) -> u64 {
    let (words, rest) = data.as_chunks::<8>();
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);
    let last = (!rest.is_empty()).then_some(&last);
    words
        .iter()
        .chain(last)
        .fold(0xcbf2_9ce4_8422_2325, |sum, word| {
            (sum ^ u64::from_le_bytes(*word)).wrapping_mul(0x0100_0000_01b3)
        })
}
