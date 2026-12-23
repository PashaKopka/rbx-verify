use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn capture_only_reads_client_and_discards_on_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let exe = root.join("roblox-studio-mcp");
    fs::write(&exe,r#"#!/usr/bin/env python3
import sys,json,os,base64,zlib,struct
def chunk(kind,b):
    return struct.pack(">I",len(b))+kind+b+struct.pack(">I",zlib.crc32(kind+b))
png=b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',4,4,8,2,0,0,0))+chunk(b'IDAT',zlib.compress(bytes(52)))+chunk(b'IEND',b'')
seen=False
for line in sys.stdin:
    msg=json.loads(line)
    if 'id' not in msg: continue
    if msg['method']=='initialize': result={'protocolVersion':'2025-06-18'}
    else:
        p=msg['params']
        if p['name']=='list_roblox_studios':
            studio={'id':'b' if seen and os.getenv('CHANGE') else 'a','placeId':42,'mode':'Play','state':'- Focused DataModel in the viewport: Client'}
            result={'content':[{'type':'text','text':json.dumps({'studios':[studio]})}]}
        else:
            assert p['name']=='screen_capture' and p['arguments']['datamodel_type']=='Client'
            seen=True
            result={'content':[{'type':'image','data':base64.b64encode(png).decode()}]}
    print(json.dumps({'id':msg['id'],'jsonrpc':'2.0','result':result}),flush=True)
"#).unwrap();
    fs::set_permissions(exe, fs::Permissions::from_mode(0o700)).unwrap();
    for change in [true, false] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rbx-verify"));
        cmd.current_dir(root)
            .env("XDG_RUNTIME_DIR", root)
            .env("XDG_STATE_HOME", root)
            .env("PATH", format!("{}:/usr/bin", root.display()))
            .args(["capture", "42", "--json", "--seconds", "1"]);
        if change {
            cmd.env("CHANGE", "1");
        }
        let output = cmd.output().unwrap();
        let job: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            output.status.code(),
            Some(if change { 3 } else { 0 }),
            "{job}"
        );
        assert_eq!(
            job["artifacts"].as_array().unwrap().len(),
            if change { 0 } else { 3 }
        );
        for a in job["artifacts"].as_array().unwrap() {
            let m = fs::metadata(a["path"].as_str().unwrap()).unwrap();
            assert!(m.len() > 0);
            assert_eq!(m.permissions().mode() & 0o777, 0o600);
        }
    }
}
