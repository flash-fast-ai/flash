import sys
n = 0
for line in open(sys.argv[1]):
    if "ERROR disk" in line:
        n += 1
        print(line, end="")
print(n)
