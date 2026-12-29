# hls recording fixture provenance

Inputs for the recorded HLS sessions in `fixtures/golden/client/hls-sessions.txt`.

- `ts-hls/*`: copies of the workspace's own `fixtures/hls/ts-hls` ffmpeg output (its `cmaf-fmp4`
  sibling is read in place by the tests).
- `key.bin`, `seg0.bin`, `seg1.bin`: a 16-byte key and the workspace's own `ts-hls/index0.ts`
  cut to 47 744 bytes plus all of `index1.ts`, encrypted by the outside tool OpenSSL (`openssl
  enc -aes-128-cbc -K <key> -iv <msn as 128-bit big endian> -nosalt`), the AES-128 segment
  scheme of RFC 8216 section 5.2. Both bodies are whole AES blocks, so no padding is added.
  Used to prove the client's decryption against an independent implementation.
