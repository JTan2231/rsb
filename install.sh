cargo build --release
sudo cp target/release/bundler /usr/local/bin/
sudo codesign --force --sign - /usr/local/bin/bundler
