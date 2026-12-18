//! QQ Music QRC lyric decryption: custom DES variant + zlib, ported from QQMusicapi.
use std::io::Read;

use flate2::read::ZlibDecoder;

type Schedule = [[u8; 6]; 16];

const SBOX: [[u8; 64]; 8] = [
    [14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12, 11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0, 15, 12, 8, 2, 4, 9, 1, 7, 5, 11, 3, 14, 10, 0, 6, 13],
    [15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 15, 12, 0, 1, 10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15, 4, 2, 11, 6, 7, 12, 0, 5, 14, 9],
    [10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5, 14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7, 1, 10, 13, 0, 6, 9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12],
    [7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2, 12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4, 3, 15, 0, 6, 10, 10, 13, 8, 9, 4, 5, 11, 12, 7, 2, 14],
    [2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15, 10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14, 11, 8, 12, 7, 1, 14, 2, 13, 6, 15, 0, 9, 10, 4, 5, 3],
    [12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13, 14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6, 4, 3, 2, 12, 9, 5, 15, 10, 11, 14, 1, 7, 6, 0, 8, 13],
    [4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5, 12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4, 10, 7, 9, 5, 0, 15, 14, 2, 3, 12],
    [13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6, 11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8, 2, 1, 14, 7, 4, 10, 8, 13, 15, 12, 9, 0, 3, 5, 6, 11],
];

fn sbox_bit(a: u32) -> usize { ((a & 32) | ((a & 31) >> 1) | ((a & 1) << 4)) as usize }
fn bit(v: u32, n: u32) -> u32 { (v >> n) & 1 }

fn initial_permutation(input: &[u8; 8]) -> (u32, u32) {
    let v0 = input[0] as u32 | ((input[1] as u32) << 8) | ((input[2] as u32) << 16) | ((input[3] as u32) << 24);
    let v1 = input[4] as u32 | ((input[5] as u32) << 8) | ((input[6] as u32) << 16) | ((input[7] as u32) << 24);
    let mut s0 = 0u32;
    let mut s1 = 0u32;
    for &(a, n) in &[(v1, 6), (v1, 14), (v1, 22), (v1, 30), (v0, 6), (v0, 14), (v0, 22), (v0, 30), (v1, 4), (v1, 12), (v1, 20), (v1, 28), (v0, 4), (v0, 12), (v0, 20), (v0, 28), (v1, 2), (v1, 10), (v1, 18), (v1, 26), (v0, 2), (v0, 10), (v0, 18), (v0, 26), (v1, 0), (v1, 8), (v1, 16), (v1, 24), (v0, 0), (v0, 8), (v0, 16), (v0, 24)] {
        s0 = (s0 << 1) | bit(a, n);
    }
    for &(a, n) in &[(v1, 7), (v1, 15), (v1, 23), (v1, 31), (v0, 7), (v0, 15), (v0, 23), (v0, 31), (v1, 5), (v1, 13), (v1, 21), (v1, 29), (v0, 5), (v0, 13), (v0, 21), (v0, 29), (v1, 3), (v1, 11), (v1, 19), (v1, 27), (v0, 3), (v0, 11), (v0, 19), (v0, 27), (v1, 1), (v1, 9), (v1, 17), (v1, 25), (v0, 1), (v0, 9), (v0, 17), (v0, 25)] {
        s1 = (s1 << 1) | bit(a, n);
    }
    (s0, s1)
}

fn inverse_permutation(s0: u32, s1: u32) -> [u8; 8] {
    let mut d = [0u8; 8];
    d[3] = (bit(s1,24)<<7 | bit(s0,24)<<6 | bit(s1,16)<<5 | bit(s0,16)<<4 | bit(s1,8)<<3 | bit(s0,8)<<2 | bit(s1,0)<<1 | bit(s0,0)) as u8;
    d[2] = (bit(s1,25)<<7 | bit(s0,25)<<6 | bit(s1,17)<<5 | bit(s0,17)<<4 | bit(s1,9)<<3 | bit(s0,9)<<2 | bit(s1,1)<<1 | bit(s0,1)) as u8;
    d[1] = (bit(s1,26)<<7 | bit(s0,26)<<6 | bit(s1,18)<<5 | bit(s0,18)<<4 | bit(s1,10)<<3 | bit(s0,10)<<2 | bit(s1,2)<<1 | bit(s0,2)) as u8;
    d[0] = (bit(s1,27)<<7 | bit(s0,27)<<6 | bit(s1,19)<<5 | bit(s0,19)<<4 | bit(s1,11)<<3 | bit(s0,11)<<2 | bit(s1,3)<<1 | bit(s0,3)) as u8;
    d[7] = (bit(s1,28)<<7 | bit(s0,28)<<6 | bit(s1,20)<<5 | bit(s0,20)<<4 | bit(s1,12)<<3 | bit(s0,12)<<2 | bit(s1,4)<<1 | bit(s0,4)) as u8;
    d[6] = (bit(s1,29)<<7 | bit(s0,29)<<6 | bit(s1,21)<<5 | bit(s0,21)<<4 | bit(s1,13)<<3 | bit(s0,13)<<2 | bit(s1,5)<<1 | bit(s0,5)) as u8;
    d[5] = (bit(s1,30)<<7 | bit(s0,30)<<6 | bit(s1,22)<<5 | bit(s0,22)<<4 | bit(s1,14)<<3 | bit(s0,14)<<2 | bit(s1,6)<<1 | bit(s0,6)) as u8;
    d[4] = (bit(s1,31)<<7 | bit(s0,31)<<6 | bit(s1,23)<<5 | bit(s0,23)<<4 | bit(s1,15)<<3 | bit(s0,15)<<2 | bit(s1,7)<<1 | bit(s0,7)) as u8;
    d
}

fn f(state: u32, key: &[u8; 6]) -> u32 {
    let t1 = ((state & 1) << 31) | ((state & 0xf800_0000) >> 1) | ((state & 0x1f80_0000) >> 3) | ((state & 0x01f8_0000) >> 5) | ((state & 0x001f_8000) >> 7);
    let t2 = ((state & 0x0001_f800) << 15) | ((state & 0x0000_1f80) << 13) | ((state & 0x0000_01f8) << 11) | ((state & 0x0000_001f) << 9) | ((state & 0x8000_0000) >> 23);
    let k0 = (((t1 >> 24) & 0xff) as u8) ^ key[0];
    let k1 = (((t1 >> 16) & 0xff) as u8) ^ key[1];
    let k2 = (((t1 >> 8) & 0xff) as u8) ^ key[2];
    let k3 = (((t2 >> 24) & 0xff) as u8) ^ key[3];
    let k4 = (((t2 >> 16) & 0xff) as u8) ^ key[4];
    let k5 = (((t2 >> 8) & 0xff) as u8) ^ key[5];
    let st = ((SBOX[0][sbox_bit((k0 >> 2) as u32)] as u32) << 28)
        | ((SBOX[1][sbox_bit((((k0 & 3) << 4) | (k1 >> 4)) as u32)] as u32) << 24)
        | ((SBOX[2][sbox_bit((((k1 & 0x0f) << 2) | (k2 >> 6)) as u32)] as u32) << 20)
        | ((SBOX[3][sbox_bit((k2 & 0x3f) as u32)] as u32) << 16)
        | ((SBOX[4][sbox_bit((k3 >> 2) as u32)] as u32) << 12)
        | ((SBOX[5][sbox_bit((((k3 & 3) << 4) | (k4 >> 4)) as u32)] as u32) << 8)
        | ((SBOX[6][sbox_bit((((k4 & 0x0f) << 2) | (k5 >> 6)) as u32)] as u32) << 4)
        | (SBOX[7][sbox_bit((k5 & 0x3f) as u32)] as u32);
    let order = [16,25,12,11,3,20,4,15,31,17,9,6,27,14,1,22,30,24,8,18,0,5,29,23,13,19,2,26,10,21,28,7];
    let mut out = 0u32;
    for &n in &order { out = (out << 1) | ((st >> n) & 1); }
    out
}

fn crypt(input: [u8; 8], key: &Schedule) -> [u8; 8] {
    let (mut s0, mut s1) = initial_permutation(&input);
    for idx in 0..15 {
        let prev = s1;
        s1 = f(s1, &key[idx]) ^ s0;
        s0 = prev;
    }
    s0 = f(s1, &key[15]) ^ s0;
    inverse_permutation(s0, s1)
}

fn key_schedule(key: &[u8; 8], decrypt: bool) -> Schedule {
    let key_rnd_shift = [1u32, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];
    let key_perm_c = [56usize,48,40,32,24,16,8,0,57,49,41,33,25,17,9,1,58,50,42,34,26,18,10,2,59,51,43,35];
    let key_perm_d = [62usize,54,46,38,30,22,14,6,61,53,45,37,29,21,13,5,60,52,44,36,28,20,12,4,27,19,11,3];
    let key_compression = [13usize,16,10,23,0,4,2,27,14,5,20,9,22,18,11,3,25,7,15,6,26,19,12,1,40,51,30,36,46,54,29,39,50,44,32,47,43,48,38,55,33,52,45,41,49,35,28,31];
    let v0 = key[0] as u32 | ((key[1] as u32) << 8) | ((key[2] as u32) << 16) | ((key[3] as u32) << 24);
    let v1 = key[4] as u32 | ((key[5] as u32) << 8) | ((key[6] as u32) << 16) | ((key[7] as u32) << 24);
    let get_bit = |b: usize| -> u32 { if b < 32 { (v0 >> (31 - b)) & 1 } else { (v1 >> (63 - b)) & 1 } };
    let mut c = 0u32;
    for (i, &b) in key_perm_c.iter().enumerate() { c |= get_bit(b) << (31 - i); }
    let mut d = 0u32;
    for (i, &b) in key_perm_d.iter().enumerate() { d |= get_bit(b) << (31 - i); }
    let mut schedule = [[0u8; 6]; 16];
    for i in 0..16 {
        let sft = key_rnd_shift[i];
        c = (c.wrapping_shl(sft) | (c >> (28 - sft))) & 0xffff_fff0;
        d = (d.wrapping_shl(sft) | (d >> (28 - sft))) & 0xffff_fff0;
        let togen = if decrypt { 15 - i } else { i };
        for j in 0..24 {
            let b = (c >> (31 - key_compression[j])) & 1;
            schedule[togen][j >> 3] |= (b as u8) << (7 - (j & 7));
        }
        for j in 24..48 {
            let b = (d >> (31 - (key_compression[j] - 27))) & 1;
            schedule[togen][j >> 3] |= (b as u8) << (7 - (j & 7));
        }
    }
    schedule
}

pub fn qrc_decrypt(hex_text: &str) -> Result<String, String> {
    let bytes = hex::decode(hex_text.trim()).map_err(|e| format!("QRC hex 解码失败: {e}"))?;
    if bytes.is_empty() { return Ok(String::new()); }
    let raw_key = b"!@#)(*$%123ZXC!@!@#)(NHL";
    let k1 = key_schedule(raw_key[0..8].try_into().unwrap(), false);
    let k2 = key_schedule(raw_key[8..16].try_into().unwrap(), true);
    let k3 = key_schedule(raw_key[16..24].try_into().unwrap(), false);
    let dec_keys = [
        key_schedule(raw_key[16..24].try_into().unwrap(), true),
        key_schedule(raw_key[8..16].try_into().unwrap(), false),
        key_schedule(raw_key[0..8].try_into().unwrap(), true),
    ];
    let _ = (k1, k2, k3);
    let mut decrypted = Vec::with_capacity(bytes.len());
    for chunk in bytes.chunks(8) {
        let mut block = [0u8; 8];
        block[..chunk.len()].copy_from_slice(chunk);
        let mut b = block;
        for sched in &dec_keys { b = crypt(b, sched); }
        decrypted.extend_from_slice(&b);
    }
    // Trim trailing zero padding emitted by the block cipher.
    while decrypted.last() == Some(&0) { decrypted.pop(); }
    let mut decoder = ZlibDecoder::new(&decrypted[..]);
    let mut out = String::new();
    decoder.read_to_string(&mut out).map_err(|e| format!("QRC zlib 解压失败: {e}"))?;
    Ok(out)
}
