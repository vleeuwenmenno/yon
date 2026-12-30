"""Turn recordings into raw bytes and add a hand-made test of features modern programs use. usage: prepare.py REC_DIR OUT_DIR"""
import sys,json,base64,glob,os
r,o=sys.argv[1:]
for f in glob.glob(r+'/*.json'):
    n=os.path.basename(f)[:-5]
    if n=='idle': continue
    d=json.load(open(f)); open(f'{o}/{n}.size','w').write(f"{d['cols']} {d['rows']}")
    open(f'{o}/{n}','wb').write(b''.join(base64.b64decode(b) for _,b in d['ev']))
e='\x1b['
m=''.join(f'scrollback line {i}\r\n' for i in range(300))
m+=f'{e}?2026h{e}38;2;255;120;0mtruecolor{e}0m {e}4:3;58:2::255:0:0mundercurl{e}0m {e}9mstrike{e}0m\r\n'
m+='\x1b]8;id=a;https://example.com\x1b\\link\x1b]8;;\x1b\\ after\r\n'
m+='wide 日本語テキスト end\r\n' + 'emoji 🚀 ✅ ⚠️ end\r\n' + 'zwj 👩‍💻 👨‍👩‍👧 end\r\n' + 'flag 🇯🇵🇳🇱 end\r\n' + 'skin 👍🏽 end\r\n' + 'combining é ñ end\r\n'
m+='box ╭──╮ ⠋⠙⠹ ▁▂▃  end\r\n'
m+=f'{e}?2026l{e}>1u{e}<u{e}?1004h{e}?1004l'
m+='x'*199+'日'+'\r\nafter wrap\r\n'
m+=f'{e}10;20r{e}20;1H'+''.join(f'\r\nregion {i}' for i in range(5))+f'{e}r{e}48;1Htabs\ta\tb{e}5Drep{e}3b\r\n'
m+=f'{e}?1049h{e}2J{e}HALT SCREEN{e}?1049l'
open(f'{o}/features','w').write(m); open(f'{o}/features.size','w').write('200 50')
