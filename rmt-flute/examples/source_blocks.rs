//! Split a transport object into source blocks (RFC 5052 §9.1).
//!
//! A 10 MB object sent as 1400-byte symbols with at most 1000 symbols per block gives the
//! block count and the size of every block; nothing here reads wire bytes.
//!
//! ```sh
//! cargo run -p rmt-flute --example source_blocks
//! ```

use rmt_flute::SourceBlockPartition;

const TRANSFER_LENGTH: u64 = 10_000_000;
const SYMBOL_LENGTH: u32 = 1400;
const MAX_BLOCK_SYMBOLS: u32 = 1000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let partition = SourceBlockPartition::new(TRANSFER_LENGTH, SYMBOL_LENGTH, MAX_BLOCK_SYMBOLS)?;
    println!(
        "{} bytes = {} source symbols in {} blocks",
        partition.transfer_length(),
        partition.source_symbols(),
        partition.num_blocks()
    );
    println!(
        "{} blocks of {} symbols, then {} blocks of {} symbols",
        partition.larger_blocks(),
        partition.larger_block_len(),
        partition.num_blocks() - partition.larger_blocks(),
        partition.smaller_block_len()
    );
    let total: u64 = (0..partition.num_blocks())
        .filter_map(|index| partition.block_len(index))
        .sum();
    assert_eq!(total, partition.source_symbols());
    println!(
        "last symbol carries {} bytes",
        partition.last_symbol_len().ok_or("empty object")?
    );
    Ok(())
}
