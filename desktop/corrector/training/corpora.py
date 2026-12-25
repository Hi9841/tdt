"""Real sentences from open corpora, one for each line: corpora/plain.txt (written) and corpora/spoken.txt."""
import json,random,re,urllib.request,os
random.seed(1); os.makedirs('corpora',exist_ok=True)
ok=lambda s:20<=len(s)<=400 and s.isascii() and not re.search(r'[\[\]{}<>_*#=|\\@]|https?:',s) and sum(c.isalpha() or c in " ,.'?!" for c in s)/len(s)>.93
spoken=set()
for f in ('tm1_self.json','tm1_woz.json'):
    for d in json.load(open('corpora/'+f,encoding='utf-8')):
        for u in d['utterances']:
            t=' '.join(u['text'].split())
            if ok(t): spoken.add(t)
plain=set()
B='https://raw.githubusercontent.com/common-voice/common-voice/main/server/data/en/'
for f in ('sentence-collector.txt','jf99.txt','ajaydee.txt','harvsents.txt','DNGros.txt','elleo.txt','est31.txt','pro.gadget.txt','reinhart1010.txt','wiki.en.rerun-2021-11.txt'):
    p='corpora/cv_'+f
    if not os.path.exists(p): urllib.request.urlretrieve(B+f,p)
    rows=[' '.join(l.split()) for l in open(p,encoding='utf-8')]
    rows=[r for r in rows if ok(r)]; random.shuffle(rows); plain.update(rows[:25000]); print(f,len(rows))
for name,s in (('plain',plain),('spoken',spoken)):
    s=sorted(s); random.shuffle(s); open(f'corpora/{name}.txt','w',encoding='utf-8',newline='\n').write('\n'.join(s)); print(name,len(s))
