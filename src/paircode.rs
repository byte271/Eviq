//! The pairing code: what `eviq serve --lan` shows for a phone to scan instead of a link.
//!
//! Payload (71 bytes): version `1`, IPv4 address (4), port (2, big-endian), certificate SHA-256
//! (32), token (32). Reed-Solomon over GF(256) (polynomial 0x11d, generator 2, first root 2^0)
//! adds 33 parity bytes, so any 16 damaged bytes are repaired. The 104 code bytes (832 bits, most
//! significant bit first) are laid out on 8 concentric rings; ring `i` (0 = innermost) holds
//! `48 + 16 i` dots, read clockwise from 12 o'clock. A lit dot is a 1.
//!
//! Geometry, as fractions of the outer radius R: ring `i` sits at radius `0.30 + 0.075 i`, dots
//! have radius 0.022, and a finder circle of radius 0.95 (stroke 0.035) has a 20-degree gap
//! centred on 12 o'clock that fixes orientation. Anything drawn inside 0.25 or outside 1.0 is
//! decoration (Pip in the middle, drifting particles around it) and carries no data.

// The server only encodes; `decode` and the ring layout are the tested reference for clients.
#![cfg_attr(not(test), allow(dead_code))]

use std::net::Ipv4Addr;

pub const RINGS: usize = 8;
pub const PARITY: usize = 33;
pub const DATA: usize = 71;

pub fn ring_len(i: usize) -> usize {
    48 + 16 * i
}

pub fn payload(ip: Ipv4Addr, port: u16, fingerprint: &[u8; 32], token: &[u8; 32]) -> [u8; DATA] {
    let mut p = [0u8; DATA];
    p[0] = 1;
    p[1..5].copy_from_slice(&ip.octets());
    p[5..7].copy_from_slice(&port.to_be_bytes());
    p[7..39].copy_from_slice(fingerprint);
    p[39..71].copy_from_slice(token);
    p
}

/// The 104 code bytes for `payload`.
pub fn encode(payload: &[u8; DATA]) -> Vec<u8> {
    let gf = Gf::new();
    let g = gf.generator(PARITY);
    let mut out = payload.to_vec();
    out.resize(DATA + PARITY, 0);
    for i in 0..DATA {
        let c = out[i];
        if c != 0 {
            for j in 1..g.len() {
                out[i + j] ^= gf.mul(g[j], c);
            }
        }
    }
    out[..DATA].copy_from_slice(payload);
    out
}

/// Repairs up to 16 damaged bytes and returns the payload, or `None` when the code is beyond repair.
pub fn decode(code: &[u8]) -> Option<[u8; DATA]> {
    if code.len() != DATA + PARITY {
        return None;
    }
    let gf = Gf::new();
    let synd: Vec<u8> = std::iter::once(0).chain((0..PARITY).map(|i| gf.eval(code, gf.pow(2, i as i32)))).collect();
    let mut msg = code.to_vec();
    if synd.iter().any(|&s| s != 0) {
        let loc = gf.error_locator(&synd)?;
        let rev: Vec<u8> = loc.iter().rev().copied().collect();
        let pos: Vec<usize> = (0..msg.len()).filter(|&i| gf.eval(&rev, gf.pow(2, i as i32)) == 0).map(|i| msg.len() - 1 - i).collect();
        if pos.len() != loc.len() - 1 {
            return None;
        }
        gf.correct(&mut msg, &synd, &pos);
        if (0..PARITY).any(|i| gf.eval(&msg, gf.pow(2, i as i32)) != 0) {
            return None;
        }
    }
    msg[..DATA].try_into().ok()
}

/// GF(256) arithmetic and the Reed-Solomon steps; polynomials are highest degree first.
struct Gf {
    exp: [u8; 512],
    log: [u8; 256],
}

impl Gf {
    fn new() -> Self {
        let (mut exp, mut log) = ([0u8; 512], [0u8; 256]);
        let mut x: u16 = 1;
        for (i, e) in exp.iter_mut().enumerate().take(255) {
            *e = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11d;
            }
        }
        for i in 255..512 {
            exp[i] = exp[i - 255];
        }
        Gf { exp, log }
    }
    fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 { 0 } else { self.exp[self.log[a as usize] as usize + self.log[b as usize] as usize] }
    }
    fn div(&self, a: u8, b: u8) -> u8 {
        if a == 0 { 0 } else { self.exp[(self.log[a as usize] as usize + 255 - self.log[b as usize] as usize) % 255] }
    }
    fn pow(&self, x: u8, p: i32) -> u8 {
        self.exp[(self.log[x as usize] as i32 * p).rem_euclid(255) as usize]
    }
    fn eval(&self, p: &[u8], x: u8) -> u8 {
        p.iter().fold(0, |y, &c| self.mul(y, x) ^ c)
    }
    fn poly_mul(&self, p: &[u8], q: &[u8]) -> Vec<u8> {
        let mut r = vec![0u8; p.len() + q.len() - 1];
        for (i, &a) in p.iter().enumerate() {
            for (j, &b) in q.iter().enumerate() {
                r[i + j] ^= self.mul(a, b);
            }
        }
        r
    }
    fn scale(&self, p: &[u8], x: u8) -> Vec<u8> {
        p.iter().map(|&c| self.mul(c, x)).collect()
    }
    fn add(p: &[u8], q: &[u8]) -> Vec<u8> {
        let n = p.len().max(q.len());
        let mut r = vec![0u8; n];
        r[n - p.len()..].copy_from_slice(p);
        for (i, &c) in q.iter().enumerate() {
            r[n - q.len() + i] ^= c;
        }
        r
    }
    fn generator(&self, n: usize) -> Vec<u8> {
        (0..n).fold(vec![1], |g, i| self.poly_mul(&g, &[1, self.pow(2, i as i32)]))
    }
    /// Berlekamp-Massey.
    fn error_locator(&self, synd: &[u8]) -> Option<Vec<u8>> {
        let (mut loc, mut old) = (vec![1u8], vec![1u8]);
        for i in 0..PARITY {
            let k = i + 1;
            let mut delta = synd[k];
            for j in 1..loc.len() {
                delta ^= self.mul(loc[loc.len() - 1 - j], synd[k - j]);
            }
            old.push(0);
            if delta != 0 {
                if old.len() > loc.len() {
                    let new = self.scale(&old, delta);
                    old = self.scale(&loc, self.div(1, delta));
                    loc = new;
                }
                loc = Self::add(&loc, &self.scale(&old, delta));
            }
        }
        let start = loc.iter().position(|&c| c != 0)?;
        let loc = loc[start..].to_vec();
        ((loc.len() - 1) * 2 <= PARITY).then_some(loc)
    }
    /// Forney: computes and applies the error magnitudes at `pos`.
    fn correct(&self, msg: &mut [u8], synd: &[u8], pos: &[usize]) {
        let coef: Vec<usize> = pos.iter().map(|&p| msg.len() - 1 - p).collect();
        let loc = coef.iter().fold(vec![1u8], |l, &c| self.poly_mul(&l, &Self::add(&[1], &[self.pow(2, c as i32), 0])));
        let rsynd: Vec<u8> = synd.iter().rev().copied().collect();
        let prod = self.poly_mul(&rsynd, &loc);
        let keep = loc.len();
        let mut eval: Vec<u8> = prod[prod.len().saturating_sub(keep)..].to_vec();
        eval.reverse();
        let x: Vec<u8> = coef.iter().map(|&c| self.pow(2, c as i32 - 255)).collect();
        let rev_eval: Vec<u8> = eval.iter().rev().copied().collect();
        for (i, &xi) in x.iter().enumerate() {
            let inv = self.div(1, xi);
            let prime = x.iter().enumerate().filter(|&(j, _)| j != i).fold(1u8, |acc, (_, &xj)| self.mul(acc, 1 ^ self.mul(inv, xj)));
            let y = self.mul(xi, self.eval(&rev_eval, inv));
            msg[pos[i]] ^= self.div(y, prime);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> [u8; DATA] {
        let fp: [u8; 32] = std::array::from_fn(|i| (i * 7 + 3) as u8);
        let token: [u8; 32] = std::array::from_fn(|i| (255 - i * 5) as u8);
        payload(Ipv4Addr::new(192, 168, 1, 20), 7421, &fp, &token)
    }

    #[test]
    fn layout_holds_exactly_the_code() {
        assert_eq!((0..RINGS).map(ring_len).sum::<usize>(), (DATA + PARITY) * 8);
    }

    #[test]
    fn round_trips_and_repairs_up_to_sixteen_bytes() {
        let p = sample();
        let code = encode(&p);
        assert_eq!(code.len(), 104);
        assert_eq!(decode(&code), Some(p));
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rand = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for errors in [1, 5, 16] {
            for _ in 0..50 {
                let mut bad = code.clone();
                let mut hit = std::collections::HashSet::new();
                while hit.len() < errors {
                    hit.insert(rand() as usize % bad.len());
                }
                for &i in &hit {
                    bad[i] ^= (rand() % 255 + 1) as u8;
                }
                assert_eq!(decode(&bad), Some(p), "{errors} errors at {hit:?}");
            }
        }
        let mut wrecked = code.clone();
        for b in wrecked.iter_mut().take(40) {
            *b ^= 0x5a;
        }
        assert_ne!(decode(&wrecked), Some(p));
    }
}
