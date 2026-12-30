import sys

n = int(sys.argv[1]) if len(sys.argv) > 1 else 4000
out = bytearray(b"P4\n%d %d\n" % (n, n))
for y in range(n):
    ci = 2.0 * y / n - 1.0
    byte = 0
    for x in range(n):
        cr = 2.0 * x / n - 1.5
        zr = zi = tr = ti = 0.0
        for _ in range(50):
            if tr + ti > 4.0:
                break
            zi = 2.0 * zr * zi + ci
            zr = tr - ti + cr
            tr = zr * zr
            ti = zi * zi
        byte = byte << 1 | (tr + ti <= 4.0)
        if x % 8 == 7:
            out.append(byte)
            byte = 0
        elif x == n - 1:
            out.append(byte << (8 - n % 8) & 255)
sys.stdout.buffer.write(out)
