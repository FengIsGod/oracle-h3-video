#[path = "../player.rs"]
mod player;
fn main() -> anyhow::Result<()> {
    let js = std::fs::read_to_string(std::env::args().nth(1).expect("player file"))?;
    let (n, s) = player::transform(
        &js,
        vec!["abcdefghijklmnop".into(), "0123456789ABCDEF".into()],
        vec!["abcdefghijklmnopqrstuvwxyz".into()],
    )?;
    assert_eq!(n["abcdefghijklmnop"], "2R_tzF2qNbwsjw");
    assert_eq!(n["0123456789ABCDEF"], "2P_rNfSEp1Mslw");
    assert_eq!(s["abcdefghijklmnopqrstuvwxyz"], "defghijklmnowqrstuvp");
    println!("EJS 0.9.0 parity: 3/3");
    Ok(())
}
