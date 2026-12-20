use super::*;

const PHRASE: &str = "  本地测试用的合成口令  ";
const PLAIN: &[u8] = &[0, 0x41, 0x42, 0x43, 0x91, 0x1b, 0xff, 0];

#[test]
fn round_trip_with_real_work_factor_and_exact_passphrase() {
    let cipher = seal(PLAIN, PHRASE).unwrap();
    assert!(
        Decryptor::new_buffered(cipher.as_slice())
            .unwrap()
            .is_scrypt()
    );
    assert!(!cipher.windows(PLAIN.len()).any(|part| part == PLAIN));
    let restored: Zeroizing<Vec<u8>> = unlock(&cipher, PHRASE).unwrap();
    assert!(restored.as_slice() == PLAIN);

    let wrong = unlock(&cipher, PHRASE.trim()).err().unwrap();
    assert_eq!(format!("{wrong:#}"), UNLOCK_FAILED);
    assert!(!format!("{wrong:?}").contains(PHRASE.trim()));
}

#[test]
fn authenticates_every_chunk_including_the_last() {
    let plain = vec![0xA5; MAX_PLAIN_BYTES];
    let mut cipher = seal(&plain, PHRASE).unwrap();
    assert!(cipher.len() <= MAX_CIPHER_BYTES);
    assert!(unlock(&cipher, PHRASE).unwrap().as_slice() == plain);

    *cipher.last_mut().unwrap() ^= 1;
    let tampered = unlock(&cipher, PHRASE).err().unwrap();
    assert_eq!(format!("{tampered:#}"), UNLOCK_FAILED);
    cipher.pop();
    assert!(unlock(&cipher, PHRASE).is_err());
}

#[test]
fn rejects_excessive_work_before_decrypting() {
    let mut cipher = seal(PLAIN, PHRASE).unwrap();
    // Change the requested cost in a synthetic age file. Its MAC is now invalid,
    // so only the specific cost rejection shows that the limit was enforced first.
    let line = cipher.split_mut(|b| *b == b'\n').nth(1).unwrap();
    let cost = line.rsplit_mut(|b| *b == b' ').next().unwrap();
    assert_eq!(cost, WORK_FACTOR.to_string().as_bytes());
    cost.copy_from_slice((WORK_FACTOR + 1).to_string().as_bytes());
    let error = unlock(&cipher, PHRASE).err().unwrap();
    assert!(error.to_string().contains("计算量超限"));
}

#[test]
fn rejects_blank_passphrases_and_oversized_inputs() {
    let long = "口".repeat(MAX_PASSPHRASE_BYTES / 3 + 1);
    for passphrase in ["", " 　", &long] {
        assert!(seal(PLAIN, passphrase).is_err());
        assert!(unlock(PLAIN, passphrase).is_err());
    }
    assert!(seal(&vec![0; MAX_PLAIN_BYTES + 1], PHRASE).is_err());
    assert!(unlock(&vec![0; MAX_CIPHER_BYTES + 1], PHRASE).is_err());
}

#[test]
fn bounds_decrypted_output_even_when_ciphertext_fits() {
    let mut recipient = scrypt::Recipient::new(SecretString::from(PHRASE));
    recipient.set_work_factor(WORK_FACTOR);
    let cipher = age::encrypt(&recipient, &vec![0; MAX_PLAIN_BYTES + 1]).unwrap();
    assert!(cipher.len() <= MAX_CIPHER_BYTES);
    let error = unlock(&cipher, PHRASE).err().unwrap();
    assert_eq!(error.to_string(), "凭据内容过大");
}

#[test]
fn rejects_plaintext_and_public_key_files() {
    let other = age::encrypt(&age::pq::Identity::generate().to_public(), PLAIN).unwrap();
    for bytes in [b"".as_slice(), PLAIN, b"https://example.invalid/", &other] {
        let error = unlock(bytes, PHRASE).err().unwrap();
        assert_eq!(format!("{error:#}"), UNLOCK_FAILED);
    }
}

#[test]
fn platform_entry_id_validation_does_not_accept_routing_strings() {
    assert!(valid_keyring_id("host-01.test"));
    assert!(!valid_keyring_id(""));
    assert!(!valid_keyring_id("host/../other"));
    assert!(!valid_keyring_id("host with space"));
}

#[test]
fn platform_round_trip_is_isolated_when_the_os_store_is_available() {
    if !platform_store_available() {
        return;
    }
    let id = format!("test-{}", uuid::Uuid::new_v4().simple());
    let bytes = b"synthetic-credential-bytes\0";
    platform_store(&id, bytes).unwrap();
    let restored = platform_load(&id).unwrap().unwrap();
    assert_eq!(restored.as_slice(), bytes);
    platform_remove(&id).unwrap();
    assert!(platform_load(&id).unwrap().is_none());
}
