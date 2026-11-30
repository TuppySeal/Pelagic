//! Reads files written by the Python app. Runs only when PELAGIC_VAULT_PY_DIR names a folder in which
//! the Python secretbox wrote keys.dat ({"openai": "sk-test-from-python"}) and passwords.dat (one login for
//! https://example.com, user "py", password "py-pass"), e.g. with
//!   python -c "import base64,json,sys; sys.path.insert(0,'.'); from atlasbrowser import secretbox as s;
//!     open(D+'/keys.dat','w').write(base64.b64encode(s.protect(json.dumps({'openai':'sk-test-from-python'}).encode())).decode()) ..."
//! (on Linux also set PELAGIC_PASSWORD_STORE=basic and ATLASBROWSER_HOME to that folder).

mod common;

use std::sync::Arc;

use vault::{KeyStore, PasswordStore, SecretBox};

#[test]
fn reads_python_files() {
    let Ok(dir) = std::env::var("PELAGIC_VAULT_PY_DIR") else { return };
    #[cfg(windows)]
    let sb = Arc::new(SecretBox::new(&dir));
    #[cfg(not(windows))]
    let sb = Arc::new(SecretBox::sealed(&dir, None, true));
    assert_eq!(KeyStore::new(&dir, sb.clone()).get_key("openai"), "sk-test-from-python");
    let ps = PasswordStore::new(&dir, sb);
    assert_eq!(ps.find("https://example.com", "py").unwrap().password, "py-pass");
}
