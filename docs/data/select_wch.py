"""Pick World Championship match games from PGN Mentor's player files for
examples/pv_stability.rs (docs/decisions.md D4).

    mkdir pgnmentor && cd pgnmentor
    for p in Kasparov Karpov Carlsen Fischer Anand Kramnik; do
      curl -sSfLO https://www.pgnmentor.com/players/$p.zip; unzip -o $p.zip
    done
    cd .. && python3 -I docs/data/select_wch.py pgnmentor wch.pgn

(Downloaded 2026-12-05; a third argument writes the game list, see
wch-games.tsv.)

Matches only (no juniors, knockouts, rapid/blitz, teams, candidates); games
deduplicated across files; at least 42 plies; per match with 6+ such games,
4 games evenly spread over the rounds. The PGN itself is not in the repo:
PGN Mentor gives no redistribution licence for its files."""
import re, sys, glob, collections
src, out = sys.argv[1], sys.argv[2]
listing = sys.argv[3] if len(sys.argv) > 3 else None
keep = re.compile(r'^(World Championship \d+th.*|PCA-World Championship|WCh( 20\d\d)?|FIDE-Wch|WCh-FIDE|Braingames WCC)$')
games = {}
for f in sorted(glob.glob(src + '/*.pgn')):
    text = open(f, encoding='latin-1').read()
    for g in re.split(r'\n(?=\[Event )', text):
        tags = dict(re.findall(r'^\[(\w+) "(.*)"\]', g, re.M))
        if not keep.match(tags.get('Event', '')):
            continue
        moves = g.split('\n\n', 1)[-1]
        plies = len(re.findall(r'\b(?:[KQRBN]?[a-h]?[1-8]?x?[a-h][1-8](?:=[QRBN])?|O-O(?:-O)?)[+#]?', moves))
        if plies < 42:
            continue
        key = (tags.get('White'), tags.get('Black'), tags.get('Date'), tags.get('Round'))
        games[key] = (tags, g.strip())
matches = collections.defaultdict(list)
for (w, b, d, r), (tags, g) in games.items():
    players = ' - '.join(sorted([w.split(',')[0], b.split(',')[0]]))
    matches[(d[:4], players)].append((tags, g))
sel = []
for k in sorted(matches):
    gs = sorted(matches[k], key=lambda x: float(re.sub(r'[^0-9.]', '', x[0].get('Round', '0')) or 0))
    if len(gs) < 6:
        continue
    n = 4
    picks = [gs[round(i * (len(gs) - 1) / (n - 1))] for i in range(n)]
    print(k, len(gs), [p[0].get('Round') for p in picks], file=sys.stderr)
    sel += picks
open(out, 'w').write('\n\n'.join(g for _, g in sel) + '\n')
if listing:
    with open(listing, 'w') as f:
        f.write('event\tround\tdate\twhite\tblack\tresult\n')
        for t, _ in sel:
            f.write('\t'.join(t.get(k, '') for k in ('Event', 'Round', 'Date', 'White', 'Black', 'Result')) + '\n')
print(len(sel), 'games', file=sys.stderr)
