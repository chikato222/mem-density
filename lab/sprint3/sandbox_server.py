"""sandbox_server.py — AIエージェントのサンドボックスを模した小さなHTTPサーバー。

実際のサンドボックスPodは「たくさんメモリを確保するが、ほとんどの時間は一部しか触らない」。
それを真似るため、起動時に2種類のメモリを用意する:
  - HOT  : リクエストのたびに全部触るメモリ（作業中のデータ）
  - COLD : めったに触らないメモリ（読み込んだライブラリ、過去の会話履歴など）
COLD は退避（swap/zswap）しても普段は困らないが、たまに触ると待たされる。
その「たまに」の確率が P_COLD。

環境変数:
  HOT_MB=20  COLD_MB=150  P_COLD=0.02  COMPRESSIBLE=0.5  PORT=8080
  COMPRESSIBLE: COLD のうち圧縮しやすいデータの割合（0=全部ランダム、1=全部圧縮しやすい）
  FILL=zero|text: 圧縮しやすい部分の中身（既定 zero）
    zero … ほぼ全部ゼロ。zswap で数十倍に縮む（段階0のベースラインはこれ。現実より有利）
    text … 英単語を並べたテキスト。現実のコードや会話履歴に近く、3〜4倍程度に縮む
"""
import os, random, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MiB = 1024 * 1024
PAGE = 4096
HOT_MB = int(os.environ.get("HOT_MB", "20"))
COLD_MB = int(os.environ.get("COLD_MB", "150"))
P_COLD = float(os.environ.get("P_COLD", "0.02"))
COMPRESSIBLE = float(os.environ.get("COMPRESSIBLE", "0.5"))
PORT = int(os.environ.get("PORT", "8080"))
FILL = os.environ.get("FILL", "zero")

def make_block(mb, compressible):
    """mb MiB のメモリを確保し、中身を書いて実際にRAMを使わせる。"""
    n_zero = int(mb * compressible)
    rnd = os.urandom(MiB)  # 1MiB の乱数。4KBページ単位ではほぼ圧縮できない
    chunks = []
    if FILL == "text":
        words = [w.encode() for w in ("def return import self value error agent tool user message "
                 "context memory file token result json list None True False the and for with").split()]
        rng = random.Random(1)
        buf = bytearray()
        while len(buf) < MiB:
            buf += rng.choice(words) + (b"\n" if rng.random() < 0.1 else b" ")
            if rng.random() < 0.05:
                buf += str(rng.getrandbits(32)).encode()   # 数字が混ざる（IDや時刻のように）
        text = bytes(buf[:MiB])
    for _ in range(n_zero):                                      # 圧縮しやすい部分
        if FILL == "text":
            c = bytearray(text)
        else:
            c = bytearray(MiB)
            c[::PAGE] = b"\x01" * (MiB // PAGE)                 # 全ページに書いて、実際にRAMを使わせる
        chunks.append(c)
    chunks += [bytearray(rnd) for _ in range(mb - n_zero)]      # 乱数（圧縮しにくい）
    return chunks

hot = make_block(HOT_MB, 0.0)
cold = make_block(COLD_MB, COMPRESSIBLE)
random.shuffle(cold)

def touch(chunks):
    s = 0
    for c in chunks:
        for off in range(0, MiB, PAGE):  # 全ページを1バイトずつ読む
            s += c[off]
    return s

class H(BaseHTTPRequestHandler):
    def do_GET(self):
        t0 = time.perf_counter()
        touch(hot)
        hit_cold = random.random() < P_COLD
        if hit_cold:
            touch(random.sample(cold, max(1, len(cold) // 10)))  # COLD の1割を触る
        body = f'{{"cold":{str(hit_cold).lower()},"ms":{(time.perf_counter()-t0)*1000:.2f}}}'.encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *a):
        pass

print(f"ready hot={HOT_MB}MiB cold={COLD_MB}MiB p_cold={P_COLD} compressible={COMPRESSIBLE}", flush=True)
ThreadingHTTPServer(("0.0.0.0", PORT), H).serve_forever()
