//! Renewing a device certificate (T242): a signed-in device asks for a new certificate for the key it already has,
//! before the one it holds runs out. Announced by `request::FEATURE_RENEWAL`.
//!
//! A device certificate is good for 90 days (docs/SECURITY-DESIGN.md section 2). Without renewal a device stops being
//! let in when that time is over, and its person needs a new invitation for it.
//!
//! Wire (integers big-endian; `bytes` is a `u16` length then that many bytes):
//! - request `RenewCertificate` (`request::RENEW_CERTIFICATE`, tag 62): `bytes csr (1 to MAX_CSR)`, a DER PKCS#10
//!   request signed with the device's own key. Answered `Ok { cursor }`, where `cursor` is the new certificate's end
//!   in Unix seconds, and then one renewed frame:
//!   `u8 tag (152) | u32 id | bytes certificate (1 to MAX_CERT) | bytes issuer_certificate (1 to MAX_CERT)`.
//!
//! The server takes only the public key from the request; the person and the device in the new certificate are the
//! ones the server has on record for the connection. The certificate the request came in on stays good until it runs
//! out, so a device that never receives the answer is not locked out.

use crate::bootstrap::MAX_CERT;
use crate::message::CodecError;

/// The first byte of a renewed frame.
pub const RENEWED_TAG: u8 = 152;

/// A renewed frame: the new device certificate and the certificate of the authority that issued it, both DER.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Renewed {
    pub certificate: Vec<u8>,
    pub issuer_certificate: Vec<u8>,
}

/// Encode the renewed frame answering `RenewCertificate` request `id`. `FieldLength` for a certificate that is empty or
/// longer than `MAX_CERT`.
pub fn encode_renewed(id: u32, renewed: &Renewed) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![RENEWED_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    for certificate in [&renewed.certificate, &renewed.issuer_certificate] {
        if certificate.is_empty() || certificate.len() > MAX_CERT {
            return Err(CodecError::FieldLength);
        }
        out.extend_from_slice(&(certificate.len() as u16).to_be_bytes());
        out.extend_from_slice(certificate);
    }
    Ok(out)
}

/// Decode exactly one renewed frame: its request id and the two certificates. Errors in the order the bytes are read.
pub fn decode_renewed(bytes: &[u8]) -> Result<(u32, Renewed), CodecError> {
    let Some(&tag) = bytes.first() else {
        return Err(CodecError::Truncated);
    };
    if tag != RENEWED_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos = 1;
    let id = u32::from_be_bytes(take::<4>(bytes, &mut pos)?);
    let leaf = certificate(bytes, &mut pos)?;
    let issuer_certificate = certificate(bytes, &mut pos)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, Renewed { certificate: leaf, issuer_certificate }))
}

fn certificate(bytes: &[u8], pos: &mut usize) -> Result<Vec<u8>, CodecError> {
    let len = u16::from_be_bytes(take::<2>(bytes, pos)?) as usize;
    if len == 0 || len > MAX_CERT {
        return Err(CodecError::FieldLength);
    }
    let end = pos.checked_add(len).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
    let out = bytes[*pos..end].to_vec();
    *pos = end;
    Ok(out)
}

fn take<const N: usize>(bytes: &[u8], pos: &mut usize) -> Result<[u8; N], CodecError> {
    let end = pos.checked_add(N).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes[*pos..end]);
    *pos = end;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap::MAX_CSR;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn the_request_and_its_frame_come_back_as_they_were_sent() -> Result<(), CodecError> {
        let request = Request::RenewCertificate { csr: vec![7; MAX_CSR] };
        assert_eq!(decode_request(&encode_request(9, &request)?)?, (9, request));

        let renewed = Renewed { certificate: vec![1, 2, 3], issuer_certificate: vec![4; MAX_CERT] };
        assert_eq!(decode_renewed(&encode_renewed(5, &renewed)?)?, (5, renewed));
        Ok(())
    }

    #[test]
    fn an_empty_or_oversized_field_and_a_frame_that_does_not_end_where_it_says_are_refused() -> Result<(), CodecError> {
        for csr in [Vec::new(), vec![0; MAX_CSR + 1]] {
            assert_eq!(encode_request(1, &Request::RenewCertificate { csr }), Err(CodecError::FieldLength));
        }
        let mut empty = encode_request(1, &Request::RenewCertificate { csr: vec![1] })?;
        empty.truncate(empty.len() - 1);
        let at = empty.len() - 1;
        empty[at] = 0;
        assert_eq!(decode_request(&empty), Err(CodecError::FieldLength));

        let good = Renewed { certificate: vec![1], issuer_certificate: vec![2] };
        for bad in [Renewed { certificate: Vec::new(), ..good.clone() }, Renewed { issuer_certificate: vec![0; MAX_CERT + 1], ..good.clone() }] {
            assert_eq!(encode_renewed(1, &bad), Err(CodecError::FieldLength));
        }
        let frame = encode_renewed(1, &good)?;
        assert_eq!(decode_renewed(&frame[..frame.len() - 1]), Err(CodecError::Truncated));
        // The same frame with a certificate of no bytes in front of the issuer's.
        let no_leaf = [&frame[..5], &[0, 0][..], &frame[8..]].concat();
        assert_eq!(decode_renewed(&no_leaf), Err(CodecError::FieldLength));
        let mut longer = frame.clone();
        longer.push(0);
        assert_eq!(decode_renewed(&longer), Err(CodecError::TrailingBytes));
        let mut other = frame;
        other[0] = RENEWED_TAG - 1;
        assert_eq!(decode_renewed(&other), Err(CodecError::BadKind(RENEWED_TAG - 1)));
        Ok(())
    }
}
