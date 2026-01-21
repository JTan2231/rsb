cargo build --release
sudo cp target/release/bundler /usr/local/bin/rsb
sudo codesign --force --sign - /usr/local/bin/rsb
