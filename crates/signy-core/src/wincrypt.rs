//! The cryptography behind PAdES, done by Windows (CryptoAPI). Private keys never
//! leave Windows: a certificate file is imported without being saved, and keys on
//! a smart card or USB token stay on the device.

use crate::error::SignyError;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{GetLastError, FILETIME};
use windows_sys::Win32::Security::Cryptography::*;

const ENCODING: u32 = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
const OID_SIGNING_CERTIFICATE_V2: &[u8] = b"1.2.840.113549.1.9.16.2.47\0";
const OID_TIMESTAMP_TOKEN: &[u8] = b"1.2.840.113549.1.9.16.2.14\0";
/// 1.2.840.113549.1.7.2, as it appears at the start of a CMS ContentInfo.
const OID_SIGNED_DATA_DER: [u8; 11] = [0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02];
const NETWORK_TIMEOUT_MS: u32 = 30_000;

fn fail(what: &str) -> SignyError {
    let code = unsafe { GetLastError() };
    let reason = std::io::Error::from_raw_os_error(code as i32);
    SignyError::Certificate(format!("{what}: {reason}"))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr() as *mut u8 }
}

unsafe fn slice<'a>(ptr: *const u8, len: u32) -> &'a [u8] {
    if ptr.is_null() {
        &[]
    } else {
        std::slice::from_raw_parts(ptr, len as usize)
    }
}

// ---------- owned handles ----------

struct Store(HCERTSTORE);
impl Drop for Store {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CertCloseStore(self.0, 0) };
        }
    }
}

struct Cert(*const CERT_CONTEXT);
impl Cert {
    fn der(&self) -> &[u8] {
        unsafe { slice((*self.0).pbCertEncoded, (*self.0).cbCertEncoded) }
    }
    fn info(&self) -> &CERT_INFO {
        unsafe { &*(*self.0).pCertInfo }
    }
    fn name(&self, issuer: bool) -> String {
        let flags = if issuer { CERT_NAME_ISSUER_FLAG } else { 0 };
        let mut buf = [0u16; 256];
        let n = unsafe { CertGetNameStringW(self.0, CERT_NAME_SIMPLE_DISPLAY_TYPE, flags, null(), buf.as_mut_ptr(), 256) };
        String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1)])
    }
    fn has_property(&self, id: u32) -> bool {
        let mut len = 0;
        unsafe { CertGetCertificateContextProperty(self.0, id, null_mut(), &mut len) != 0 }
    }
    fn has_private_key(&self) -> bool {
        [CERT_KEY_PROV_INFO_PROP_ID, CERT_KEY_CONTEXT_PROP_ID, CERT_NCRYPT_KEY_HANDLE_PROP_ID]
            .into_iter()
            .any(|id| self.has_property(id))
    }
    /// False for certificates whose key usage excludes signing, such as encryption ones.
    fn may_sign(&self) -> bool {
        let mut usage = [0u8; 2];
        let present = unsafe { CertGetIntendedKeyUsage(ENCODING, self.info(), usage.as_mut_ptr(), 2) } != 0;
        !present || usage[0] & (CERT_DIGITAL_SIGNATURE_KEY_USAGE | CERT_NON_REPUDIATION_KEY_USAGE) as u8 != 0
    }
    fn time_valid(&self) -> bool {
        unsafe { CertVerifyTimeValidity(null(), self.info()) == 0 }
    }
    fn is_self_signed(&self) -> bool {
        unsafe { CertCompareCertificateName(ENCODING, &self.info().Subject, &self.info().Issuer) != 0 }
    }
    fn thumbprint(&self) -> String {
        hex::encode_upper(Sha256::digest(self.der()))
    }
}
impl Drop for Cert {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CertFreeCertificateContext(self.0) };
        }
    }
}

fn certificates(store: &Store) -> Vec<Cert> {
    let mut out = Vec::new();
    let mut current: *mut CERT_CONTEXT = null_mut();
    loop {
        // Each call frees the context passed in, so keep our own reference.
        current = unsafe { CertEnumCertificatesInStore(store.0, current) };
        if current.is_null() {
            return out;
        }
        out.push(Cert(unsafe { CertDuplicateCertificateContext(current) }));
    }
}

/// The certificate path from `cert` towards its root, with Windows' verdict on it.
struct Chain {
    certs: Vec<Cert>,
    errors: u32,
}

fn chain(cert: &Cert, extra: HCERTSTORE, at: Option<FILETIME>, online: bool) -> Result<Chain, SignyError> {
    let mut para: CERT_CHAIN_PARA = unsafe { std::mem::zeroed() };
    para.cbSize = std::mem::size_of::<CERT_CHAIN_PARA>() as u32;
    let flags = if online { 0 } else { CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL | CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE };
    let time = at.as_ref().map_or(null(), |t| t as *const FILETIME);
    let mut context: *mut CERT_CHAIN_CONTEXT = null_mut();
    let ok = unsafe { CertGetCertificateChain(null_mut(), cert.0, time, extra, &para, flags, null(), &mut context) };
    if ok == 0 || context.is_null() {
        return Err(fail("could not build the certificate chain"));
    }
    let mut certs = Vec::new();
    let errors = unsafe {
        let ctx = &*context;
        if ctx.cChain > 0 {
            let simple = &**ctx.rgpChain;
            for i in 0..simple.cElement as usize {
                let element = &**simple.rgpElement.add(i);
                certs.push(Cert(CertDuplicateCertificateContext(element.pCertContext)));
            }
        }
        let errors = ctx.TrustStatus.dwErrorStatus;
        CertFreeCertificateChain(context);
        errors
    };
    Ok(Chain { certs, errors })
}

// ---------- signing identity ----------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CertInfo {
    /// SHA-256 of the certificate, used to find it again.
    pub thumbprint: String,
    pub subject: String,
    pub issuer: String,
    pub not_after: String,
}

fn file_time_to_utc(t: &FILETIME) -> Option<DateTime<Utc>> {
    let ticks = (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    DateTime::from_timestamp((ticks / 10_000_000) as i64 - 11_644_473_600, 0)
}

fn describe(cert: &Cert) -> CertInfo {
    CertInfo {
        thumbprint: cert.thumbprint(),
        subject: cert.name(false),
        issuer: cert.name(true),
        not_after: file_time_to_utc(&cert.info().NotAfter).map(|t| t.to_rfc3339()).unwrap_or_default(),
    }
}

/// A certificate with its private key, ready to sign.
pub struct Identity {
    cert: Cert,
    /// Certificates that came with it, used to complete the chain.
    store: Store,
}

fn open_user_store(store_name: &str) -> Result<Store, SignyError> {
    let name = wide(store_name);
    let flags = CERT_SYSTEM_STORE_CURRENT_USER | CERT_STORE_OPEN_EXISTING_FLAG | CERT_STORE_READONLY_FLAG;
    let handle = unsafe { CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, flags, name.as_ptr().cast()) };
    if handle.is_null() {
        return Err(fail("could not open the Windows certificate store"));
    }
    Ok(Store(handle))
}

/// Certificates in a Windows store ("MY" is the personal one) that can sign right now.
/// Smart cards and USB tokens appear here once their driver is installed.
pub fn list_store(store_name: &str) -> Result<Vec<CertInfo>, SignyError> {
    let store = open_user_store(store_name)?;
    Ok(certificates(&store)
        .iter()
        .filter(|c| c.has_private_key() && c.may_sign() && c.time_valid())
        .map(describe)
        .collect())
}

impl Identity {
    /// Loads a .p12 / .pfx file. The key is held in memory only.
    pub fn from_pkcs12(bytes: &[u8], password: &str) -> Result<Self, SignyError> {
        let mut secret = wide(password);
        let data = blob(bytes);
        let handle = unsafe { PFXImportCertStore(&data, secret.as_ptr(), PKCS12_NO_PERSIST_KEY | PKCS12_ALWAYS_CNG_KSP) };
        let error = unsafe { GetLastError() };
        secret.iter_mut().for_each(|c| unsafe { std::ptr::write_volatile(c, 0) });
        if handle.is_null() {
            return Err(SignyError::Certificate(if error == 86 {
                "wrong password for this certificate file".into()
            } else {
                "this is not a certificate file Windows can read (.p12 or .pfx)".into()
            }));
        }
        let store = Store(handle);
        let cert = certificates(&store)
            .into_iter()
            .filter(Cert::has_private_key)
            .max_by_key(|c| (c.time_valid(), c.may_sign()))
            .ok_or_else(|| SignyError::Certificate("the file has no certificate with a private key".into()))?;
        Self { cert, store }.usable()
    }

    /// Picks a certificate from a Windows store by its thumbprint.
    pub fn from_store(store_name: &str, thumbprint: &str) -> Result<Self, SignyError> {
        let store = open_user_store(store_name)?;
        let cert = certificates(&store)
            .into_iter()
            .find(|c| c.has_private_key() && c.thumbprint().eq_ignore_ascii_case(thumbprint))
            .ok_or_else(|| SignyError::Certificate("that certificate is no longer available. Is the token plugged in?".into()))?;
        Self { cert, store }.usable()
    }

    fn usable(self) -> Result<Self, SignyError> {
        if !self.cert.time_valid() {
            return Err(SignyError::Certificate("this certificate has expired or is not valid yet".into()));
        }
        if !self.cert.may_sign() {
            return Err(SignyError::Certificate("this certificate is not meant for signing".into()));
        }
        Ok(self)
    }

    pub fn info(&self) -> CertInfo {
        describe(&self.cert)
    }

    /// A detached CAdES signature over `data`, with the signing certificate bound in
    /// (signing-certificate-v2) and no signing-time attribute, as PAdES requires.
    pub fn sign_detached(&self, data: &[u8], online: bool) -> Result<Vec<u8>, SignyError> {
        let path = chain(&self.cert, self.store.0, None, online)?;
        let mut included: Vec<*mut CERT_CONTEXT> = path.certs.iter().map(|c| c.0 as *mut CERT_CONTEXT).collect();
        if included.is_empty() {
            included.push(self.cert.0 as *mut CERT_CONTEXT);
        }
        // SigningCertificateV2 { certs: [ ESSCertIDv2 { certHash } ] } with the default SHA-256.
        let mut binding = vec![0x30, 0x26, 0x30, 0x24, 0x30, 0x22, 0x04, 0x20];
        binding.extend_from_slice(&Sha256::digest(self.cert.der()));
        let mut value = blob(&binding);
        let mut attribute = CRYPT_ATTRIBUTE {
            pszObjId: OID_SIGNING_CERTIFICATE_V2.as_ptr() as *mut u8,
            cValue: 1,
            rgValue: &mut value,
        };

        let mut para: CRYPT_SIGN_MESSAGE_PARA = unsafe { std::mem::zeroed() };
        para.cbSize = std::mem::size_of::<CRYPT_SIGN_MESSAGE_PARA>() as u32;
        para.dwMsgEncodingType = ENCODING;
        para.pSigningCert = self.cert.0;
        para.HashAlgorithm.pszObjId = szOID_NIST_sha256 as *mut u8;
        para.cMsgCert = included.len() as u32;
        para.rgpMsgCert = included.as_mut_ptr();
        para.cAuthAttr = 1;
        para.rgAuthAttr = &mut attribute;

        // One call with a large buffer, so a token asks for its PIN only once.
        let mut out = vec![0u8; 64 * 1024];
        let mut len = out.len() as u32;
        let pointers = [data.as_ptr()];
        let sizes = [data.len() as u32];
        let ok = unsafe { CryptSignMessage(&para, 1, 1, pointers.as_ptr(), sizes.as_ptr(), out.as_mut_ptr(), &mut len) };
        if ok == 0 {
            return Err(fail("Windows could not sign with this certificate"));
        }
        out.truncate(len as usize);
        Ok(name_ecdsa_algorithm(out))
    }
}

// ---------- CMS messages ----------

struct Message(*mut c_void);
impl Drop for Message {
    fn drop(&mut self) {
        unsafe { CryptMsgClose(self.0) };
    }
}

impl Message {
    fn decode(cms: &[u8], flags: u32) -> Result<Self, SignyError> {
        let handle = unsafe { CryptMsgOpenToDecode(ENCODING, flags, 0, 0, null(), null()) };
        if handle.is_null() {
            return Err(fail("could not read the signature"));
        }
        let message = Self(handle);
        if unsafe { CryptMsgUpdate(message.0, cms.as_ptr(), cms.len() as u32, 1) } == 0 {
            return Err(fail("could not read the signature"));
        }
        Ok(message)
    }

    /// A message parameter, in a buffer aligned for the structures Windows puts there.
    fn param(&self, kind: u32) -> Option<(Vec<u64>, usize)> {
        let mut len = 0u32;
        if unsafe { CryptMsgGetParam(self.0, kind, 0, null_mut(), &mut len) } == 0 {
            return None;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        if unsafe { CryptMsgGetParam(self.0, kind, 0, buf.as_mut_ptr().cast(), &mut len) } == 0 {
            return None;
        }
        Some((buf, len as usize))
    }

    fn bytes(&self, kind: u32) -> Option<Vec<u8>> {
        let (buf, len) = self.param(kind)?;
        Some(unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), len) }.to_vec())
    }

    /// The first value of an unsigned attribute of the first signer.
    fn unsigned_attribute(&self, oid: &[u8]) -> Option<Vec<u8>> {
        let (buf, _) = self.param(CMSG_SIGNER_UNAUTH_ATTR_PARAM)?;
        unsafe {
            let attributes = &*buf.as_ptr().cast::<CRYPT_ATTRIBUTES>();
            (0..attributes.cAttr as usize).map(|i| &*attributes.rgAttr.add(i)).find_map(|a| {
                let found = std::ffi::CStr::from_ptr(a.pszObjId.cast()).to_bytes_with_nul() == oid;
                (found && a.cValue > 0).then(|| slice((*a.rgValue).pbData, (*a.rgValue).cbData).to_vec())
            })
        }
    }
}

fn message_certificates(cms: &[u8]) -> Result<Store, SignyError> {
    let handle = unsafe { CryptGetMessageCertificates(ENCODING, 0, 0, cms.as_ptr(), cms.len() as u32) };
    if handle.is_null() {
        return Err(fail("could not read the certificates in the signature"));
    }
    Ok(Store(handle))
}

/// DER header of a constructed value with `tag` and `len` content bytes.
fn der_header(tag: u8, len: usize) -> Vec<u8> {
    if len < 128 {
        return vec![tag, len as u8];
    }
    let bytes: Vec<u8> = len.to_be_bytes().into_iter().skip_while(|&b| b == 0).collect();
    [vec![tag, 0x80 | bytes.len() as u8], bytes].concat()
}

/// Length of the DER value at the start of `data`, ignoring any padding after it.
fn der_length(data: &[u8]) -> Option<usize> {
    let first = *data.get(1)? as usize;
    if first < 128 {
        return Some(2 + first).filter(|&n| n <= data.len());
    }
    let count = first & 0x7F;
    if count == 0 || count > 4 {
        return None;
    }
    let len = data.get(2..2 + count)?.iter().fold(0usize, |n, &b| (n << 8) | b as usize);
    (2 + count).checked_add(len).filter(|&n| n <= data.len())
}

/// Re-encoding may yield a bare SignedData; PDF readers need the ContentInfo around it.
fn as_content_info(message: Vec<u8>) -> Vec<u8> {
    let header = if message.get(1).is_some_and(|&b| b >= 128) { 2 + (message[1] & 0x7F) as usize } else { 2 };
    if message.get(header..).is_some_and(|rest| rest.starts_with(&OID_SIGNED_DATA_DER)) {
        return message;
    }
    let explicit = [der_header(0xA0, message.len()), message].concat();
    let body = [OID_SIGNED_DATA_DER.to_vec(), explicit].concat();
    [der_header(0x30, body.len()), body].concat()
}

/// The values inside a constructed DER value.
fn der_children(der: &[u8]) -> Option<Vec<&[u8]>> {
    let first = *der.get(1)?;
    let header = if first < 128 { 2 } else { 2 + (first & 0x7F) as usize };
    let mut rest = der.get(header..der_length(der)?)?;
    let mut out = Vec::new();
    while !rest.is_empty() {
        let (value, after) = rest.split_at(der_length(rest)?);
        out.push(value);
        rest = after;
    }
    Some(out)
}

/// Rebuilds `der` with the value found by following `path` replaced.
/// Each step names a child, counted from the end when negative.
fn der_replace(der: &[u8], path: &[isize], with: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let Some((&step, rest)) = path.split_first() else { return with(der) };
    let children = der_children(der)?;
    let at = if step < 0 { children.len().checked_sub(step.unsigned_abs())? } else { step as usize };
    let changed = der_replace(children.get(at)?, rest, with)?;
    let body: Vec<u8> = children.iter().enumerate().flat_map(|(i, c)| if i == at { &changed[..] } else { c }).copied().collect();
    Some([der_header(der[0], body.len()), body].concat())
}

/// For elliptic-curve keys Windows puts the key type where RFC 5753 asks for the
/// signature algorithm. That field is not itself signed, so it can be corrected.
fn name_ecdsa_algorithm(cms: Vec<u8>) -> Vec<u8> {
    const EC_PUBLIC_KEY: [u8; 9] = [0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01];
    const ECDSA_SHA256: [u8; 12] = [0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02];
    // ContentInfo, [0], SignedData, signerInfos, first SignerInfo, signatureAlgorithm.
    let fixed = der_replace(&cms, &[-1, 0, -1, 0, 4], &|algorithm| {
        der_children(algorithm)?.first().filter(|oid| **oid == EC_PUBLIC_KEY)?;
        Some(ECDSA_SHA256.to_vec())
    });
    fixed.unwrap_or(cms)
}

// ---------- timestamps ----------

/// Asks an RFC 3161 server for a timestamp over `data`. Only a SHA-256 hash is sent.
pub fn timestamp(url: &str, data: &[u8]) -> Result<Vec<u8>, SignyError> {
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(SignyError::Certificate("the timestamp server address must start with http:// or https://".into()));
    }
    let url_w = wide(url);
    let mut para: CRYPT_TIMESTAMP_PARA = unsafe { std::mem::zeroed() };
    para.fRequestCerts = 1;
    let mut context: *mut CRYPT_TIMESTAMP_CONTEXT = null_mut();
    let ok = unsafe {
        CryptRetrieveTimeStamp(
            url_w.as_ptr(),
            0,
            NETWORK_TIMEOUT_MS,
            szOID_NIST_sha256,
            &para,
            data.as_ptr(),
            data.len() as u32,
            &mut context,
            null_mut(),
            null_mut(),
        )
    };
    if ok == 0 || context.is_null() {
        return Err(fail(&format!("no timestamp from {url}")));
    }
    let token = unsafe {
        let token = slice((*context).pbEncoded, (*context).cbEncoded).to_vec();
        CryptMemFree(context.cast());
        token
    };
    Ok(token)
}

/// Adds a signature timestamp (the step from B-B to B-T).
pub fn add_timestamp(cms: &[u8], url: &str) -> Result<Vec<u8>, SignyError> {
    let message = Message::decode(cms, 0)?;
    let signature = message.bytes(CMSG_ENCRYPTED_DIGEST).ok_or_else(|| fail("could not read the signature value"))?;
    let token = timestamp(url, &signature)?;

    let mut value = blob(&token);
    let attribute =
        CRYPT_ATTRIBUTE { pszObjId: OID_TIMESTAMP_TOKEN.as_ptr() as *mut u8, cValue: 1, rgValue: &mut value };
    let mut encoded = vec![0u8; token.len() + 1024];
    let mut len = encoded.len() as u32;
    let ok = unsafe {
        CryptEncodeObjectEx(
            ENCODING,
            PKCS_ATTRIBUTE,
            (&attribute as *const CRYPT_ATTRIBUTE).cast(),
            0,
            null(),
            encoded.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if ok == 0 {
        return Err(fail("could not encode the timestamp"));
    }
    encoded.truncate(len as usize);
    let para = CMSG_CTRL_ADD_SIGNER_UNAUTH_ATTR_PARA {
        cbSize: std::mem::size_of::<CMSG_CTRL_ADD_SIGNER_UNAUTH_ATTR_PARA>() as u32,
        dwSignerIndex: 0,
        blob: blob(&encoded),
    };
    let ok = unsafe {
        CryptMsgControl(message.0, 0, CMSG_CTRL_ADD_SIGNER_UNAUTH_ATTR, (&para as *const CMSG_CTRL_ADD_SIGNER_UNAUTH_ATTR_PARA).cast())
    };
    if ok == 0 {
        return Err(fail("could not add the timestamp to the signature"));
    }
    let out = message.bytes(CMSG_ENCODED_MESSAGE).ok_or_else(|| fail("could not re-encode the signature"))?;
    Ok(as_content_info(out))
}

/// Verifies a timestamp token against the data it should cover.
fn open_timestamp(token: &[u8], data: &[u8]) -> Result<(DateTime<Utc>, Cert, Store), SignyError> {
    let mut context: *mut CRYPT_TIMESTAMP_CONTEXT = null_mut();
    let mut signer: *mut CERT_CONTEXT = null_mut();
    let mut store: HCERTSTORE = null_mut();
    let ok = unsafe {
        CryptVerifyTimeStampSignature(
            token.as_ptr(),
            token.len() as u32,
            data.as_ptr(),
            data.len() as u32,
            null_mut(),
            &mut context,
            &mut signer,
            &mut store,
        )
    };
    if ok == 0 || context.is_null() {
        return Err(SignyError::Certificate("the timestamp does not match".into()));
    }
    let (signer, store) = (Cert(signer), Store(store));
    let time = unsafe {
        // Windows does not align this structure within the buffer it returns.
        let info = std::ptr::read_unaligned((*context).pTimeStamp);
        let time = file_time_to_utc(&info.ftTime);
        CryptMemFree(context.cast());
        time
    };
    Ok((time.ok_or_else(|| SignyError::Certificate("the timestamp has no time".into()))?, signer, store))
}

// ---------- revocation ----------

struct Crl(*const CRL_CONTEXT);
impl Drop for Crl {
    fn drop(&mut self) {
        unsafe { CertFreeCRLContext(self.0) };
    }
}

impl Crl {
    fn parse(der: &[u8]) -> Option<Self> {
        let context = unsafe { CertCreateCRLContext(ENCODING, der.as_ptr(), der.len() as u32) };
        (!context.is_null()).then(|| Self(context))
    }
    fn der(&self) -> &[u8] {
        unsafe { slice((*self.0).pbCrlEncoded, (*self.0).cbCrlEncoded) }
    }
    /// Issued and signed by `issuer`.
    fn is_from(&self, issuer: &Cert) -> bool {
        unsafe {
            let info = &*(*self.0).pCrlInfo;
            CertCompareCertificateName(ENCODING, &info.Issuer, &issuer.info().Subject) != 0
                && CryptVerifyCertificateSignature(
                    0,
                    ENCODING,
                    (*self.0).pbCrlEncoded,
                    (*self.0).cbCrlEncoded,
                    &issuer.info().SubjectPublicKeyInfo,
                ) != 0
        }
    }
    fn revokes(&self, cert: &Cert) -> bool {
        let mut entry: *mut CRL_ENTRY = null_mut();
        let ok = unsafe { CertFindCertificateInCRL(cert.0, self.0, 0, null(), &mut entry) };
        ok != 0 && !entry.is_null()
    }
}

/// The CRL addresses a certificate publishes.
fn crl_urls(cert: &Cert) -> Vec<String> {
    let mut len = 0u32;
    let get = |buf: *mut CRYPT_URL_ARRAY, len: &mut u32| unsafe {
        CryptGetObjectUrl(URL_OID_CERTIFICATE_CRL_DIST_POINT, cert.0.cast(), 0, buf, len, null_mut(), null_mut(), null())
    };
    if get(null_mut(), &mut len) == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    let array = buf.as_mut_ptr().cast::<CRYPT_URL_ARRAY>();
    if get(array, &mut len) == 0 {
        return Vec::new();
    }
    unsafe {
        (0..(*array).cUrl as usize)
            .map(|i| {
                let url = *(*array).rgwszUrl.add(i);
                let n = (0..).take_while(|&k| *url.add(k) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(url, n))
            })
            .collect()
    }
}

fn download_crl(url: &str) -> Option<Crl> {
    let url_w = wide(url);
    let mut object: *mut c_void = null_mut();
    let ok = unsafe {
        CryptRetrieveObjectByUrlW(
            url_w.as_ptr(),
            CONTEXT_OID_CRL,
            CRYPT_WIRE_ONLY_RETRIEVAL,
            NETWORK_TIMEOUT_MS,
            &mut object,
            0,
            null(),
            null(),
            null_mut(),
        )
    };
    (ok != 0 && !object.is_null()).then(|| Crl(object.cast::<CRL_CONTEXT>()))
}

/// What B-LT stores so a signature can still be checked years from now.
#[derive(Default)]
pub struct ValidationData {
    pub certs: Vec<Vec<u8>>,
    pub crls: Vec<Vec<u8>>,
}

fn collect(cert: &Cert, extra: &Store, out: &mut ValidationData) -> Result<(), SignyError> {
    let path = chain(cert, extra.0, None, true)?;
    if !path.certs.last().is_some_and(Cert::is_self_signed) {
        return Err(SignyError::Certificate(format!(
            "could not find every issuer certificate for “{}”, so long-term data would be incomplete. Use level B-T",
            cert.name(false)
        )));
    }
    for (i, current) in path.certs.iter().enumerate() {
        if !out.certs.iter().any(|c| c == current.der()) {
            out.certs.push(current.der().to_vec());
        }
        let Some(issuer) = path.certs.get(i + 1) else { break };
        let crl = crl_urls(current)
            .iter()
            .filter(|u| u.to_ascii_lowercase().starts_with("http"))
            .filter_map(|u| download_crl(u))
            .find(|crl| crl.is_from(issuer))
            .ok_or_else(|| {
                SignyError::Certificate(format!(
                    "no revocation list is available for “{}”, so level B-LT cannot be reached. Use level B-T",
                    current.name(false)
                ))
            })?;
        if crl.revokes(current) {
            return Err(SignyError::Certificate(format!("the certificate “{}” has been revoked", current.name(false))));
        }
        if !out.crls.iter().any(|c| c == crl.der()) {
            out.crls.push(crl.der().to_vec());
        }
    }
    Ok(())
}

/// Certificates and revocation lists for the signer and the timestamp server.
pub fn validation_data(cms: &[u8]) -> Result<ValidationData, SignyError> {
    let message = Message::decode(cms, 0)?;
    let signature = message.bytes(CMSG_ENCRYPTED_DIGEST).ok_or_else(|| fail("could not read the signature value"))?;
    let certs = message_certificates(cms)?;
    let signer = signer_of(&message, &certs)?;
    let mut out = ValidationData::default();
    collect(&signer, &certs, &mut out)?;
    if let Some(token) = message.unsigned_attribute(OID_TIMESTAMP_TOKEN) {
        let (_, tsa, store) = open_timestamp(&token, &signature)?;
        collect(&tsa, &store, &mut out)?;
    }
    Ok(out)
}

// ---------- checking ----------

fn signer_of(message: &Message, certs: &Store) -> Result<Cert, SignyError> {
    let (buf, _) = message.param(CMSG_SIGNER_CERT_INFO_PARAM).ok_or_else(|| fail("the signature names no signer"))?;
    let found = unsafe { CertGetSubjectCertificateFromStore(certs.0, ENCODING, buf.as_ptr().cast::<CERT_INFO>()) };
    if found.is_null() {
        return Err(SignyError::Certificate("the signer's certificate is not in the signature".into()));
    }
    Ok(Cert(found))
}

pub struct Checked {
    pub signer: String,
    pub issuer: String,
    pub timestamp: Option<DateTime<Utc>>,
    pub trust_problems: Vec<String>,
    pub revocation: String,
}

fn utc_to_file_time(t: DateTime<Utc>) -> FILETIME {
    let ticks = ((t.timestamp() + 11_644_473_600) as u64) * 10_000_000;
    FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 }
}

/// Windows' view of the signer's chain, offline, plus the revocation lists in the file.
fn judge(signer: &Cert, certs: &Store, at: Option<DateTime<Utc>>, crls: &[Vec<u8>], timestamp: Option<DateTime<Utc>>) -> Result<Checked, SignyError> {
    let path = chain(signer, certs.0, at.map(utc_to_file_time), false)?;
    let crls: Vec<Crl> = crls.iter().filter_map(|c| Crl::parse(c)).collect();
    let mut revoked = false;
    let mut all_covered = path.certs.len() > 1;
    for pair in path.certs.windows(2) {
        let relevant: Vec<&Crl> = crls.iter().filter(|c| c.is_from(&pair[1])).collect();
        all_covered &= !relevant.is_empty();
        revoked |= relevant.iter().any(|c| c.revokes(&pair[0]));
    }
    let mut problems = Vec::new();
    for (bit, text) in [
        (CERT_TRUST_IS_UNTRUSTED_ROOT, "Windows does not trust the issuer on this computer"),
        (CERT_TRUST_IS_PARTIAL_CHAIN, "an issuer certificate is missing"),
        (CERT_TRUST_IS_NOT_TIME_VALID, "a certificate in the chain had expired"),
        (CERT_TRUST_IS_NOT_SIGNATURE_VALID, "a certificate in the chain has a bad signature"),
        (CERT_TRUST_IS_REVOKED, "a certificate in the chain is revoked"),
    ] {
        if path.errors & bit != 0 {
            problems.push(text.to_string());
        }
    }
    if revoked && path.errors & CERT_TRUST_IS_REVOKED == 0 {
        problems.push("the certificate is on a revocation list in this file".into());
    }
    let revocation = if revoked { "revoked" } else if all_covered { "not revoked" } else { "not checked" };
    Ok(Checked {
        signer: signer.name(false),
        issuer: signer.name(true),
        timestamp,
        trust_problems: problems,
        revocation: revocation.into(),
    })
}

/// Checks a detached signature against the bytes it covers.
pub fn check_signature(contents: &[u8], data: &[u8], crls: &[Vec<u8>]) -> Result<Checked, SignyError> {
    let cms = &contents[..der_length(contents).ok_or_else(|| SignyError::Certificate("the signature is damaged".into()))?];
    let mut para: CRYPT_VERIFY_MESSAGE_PARA = unsafe { std::mem::zeroed() };
    para.cbSize = std::mem::size_of::<CRYPT_VERIFY_MESSAGE_PARA>() as u32;
    para.dwMsgAndCertEncodingType = ENCODING;
    let pointers = [data.as_ptr()];
    let sizes = [data.len() as u32];
    let mut signer: *mut CERT_CONTEXT = null_mut();
    let ok = unsafe {
        CryptVerifyDetachedMessageSignature(&para, 0, cms.as_ptr(), cms.len() as u32, 1, pointers.as_ptr(), sizes.as_ptr(), &mut signer)
    };
    if ok == 0 {
        return Err(SignyError::Certificate("the signature does not match the file".into()));
    }
    let signer = Cert(signer);
    let certs = message_certificates(cms)?;
    let message = Message::decode(cms, 0)?;
    let timestamp = match message.unsigned_attribute(OID_TIMESTAMP_TOKEN) {
        Some(token) => {
            let value = message.bytes(CMSG_ENCRYPTED_DIGEST).unwrap_or_default();
            Some(open_timestamp(&token, &value)?.0)
        }
        None => None,
    };
    judge(&signer, &certs, timestamp, crls, timestamp)
}

/// Checks a document timestamp against the bytes it covers.
pub fn check_timestamp(contents: &[u8], data: &[u8], crls: &[Vec<u8>]) -> Result<Checked, SignyError> {
    let token = &contents[..der_length(contents).ok_or_else(|| SignyError::Certificate("the timestamp is damaged".into()))?];
    let (time, signer, store) = open_timestamp(token, data)?;
    judge(&signer, &store, Some(time), crls, Some(time))
}
