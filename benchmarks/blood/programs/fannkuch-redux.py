import sys


def fannkuch(n):
    perm1 = list(range(n))
    count = [0] * n
    most = turn = total = 0
    r = n
    while True:
        while r != 1:
            count[r - 1] = r
            r -= 1
        perm = perm1[:]
        flips = 0
        while k := perm[0]:
            perm[: k + 1] = perm[k::-1]
            flips += 1
        most = max(most, flips)
        total += flips if turn % 2 == 0 else -flips
        while True:
            if r == n:
                return total, most
            perm1.insert(r, perm1.pop(0))
            count[r] -= 1
            if count[r] > 0:
                break
            r += 1
        turn += 1


n = int(sys.argv[1]) if len(sys.argv) > 1 else 10
total, most = fannkuch(n)
print(f"{total}\nPfannkuchen({n}) = {most}")
