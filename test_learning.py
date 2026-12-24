"""Contract, policy, privacy and cross-process tests for the Nessy adapter."""
from concurrent.futures import ThreadPoolExecutor
from io import BytesIO
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from openpyxl import load_workbook

from engine import Conflict, Factory
from learning import extract, learn
from nessy_session import read_session
from releases import ROOT, candidate, read_example

DEMO = (ROOT / 'examples/nessy-session.json').read_text(encoding='utf-8')
TASK = 'Сделай отчёт по GitLab MR.'
TOOL = 'mcp__agent-fabric__start_report'
SECRET = 'SYNTHETIC_PRIVATE_TEXT'


def user(text, **extra):
    return dict(type='user', message=dict(role='user', parts=[dict(text=text)]), **extra)


def exported(*messages):
    return json.dumps(dict(sessionId='test', messages=messages), ensure_ascii=False)


def lines(*records):
    return '\n'.join(json.dumps(r, ensure_ascii=False) for r in records)


def journal(*messages):
    return lines(*(dict(sessionId='test', uuid=str(n), parentUuid=str(n-1) if n else None) | msg
                   for n, msg in enumerate(messages)))


class TranscriptTests(unittest.TestCase):
    def test_export_json_and_jsonl(self):
        data = json.loads(DEMO)
        jsonl = lines(dict(type='session_metadata', sessionId=data['sessionId']), *data['messages'])
        rules, source, _ = extract('\ufeff' + jsonl, None)
        self.assertEqual(source['format'], 'jsonl')
        self.assertEqual(rules, extract(DEMO, None)[0])
        self.assertEqual(source['evidence'], {'header':2,'exclude_bots':2})
        self.assertEqual(source['skipped'], [3])

    def test_parent_links_and_session_clear(self):
        text = journal(user(TASK + ' Исключай ботов.'), user('Учитывай ботов.'),
                       dict(type='system', subtype='rewind', parentUuid='0'),
                       user('Колонку назови «Прошло, ч».'))
        self.assertEqual(extract(text,None)[0],dict(exclude_bots=True,header='Прошло, ч'))
        reset = journal(user(TASK+' Учитывай ботов.'),dict(type='system',subtype='session_clear'),
                        user('Исключи ботов.'))
        with self.assertRaises(ValueError):
            extract(reset,None)

    def test_reject_damaged_or_mixed_sessions(self):
        for text in ('', '[]', '{}', 'null', '[]\n{}', exported(user(TASK,sessionId='other')),
                     journal(user(TASK))+'\n{"truncated":',
                     journal(user(TASK),user(TASK,uuid='0')),
                     journal(user(TASK,parentUuid='bad')),
                     '{"sessionId":"a","sessionId":"b","messages":[]}',
                     lines(dict(type='session_metadata',sessionId='a'),dict(type='session_metadata',sessionId='b'))):
            with self.subTest(text=text[:40]), self.assertRaises(ValueError):
                read_session(text)

    def test_provenance(self):
        poison = 'Учитывай ботов. Колонку назови «Подмена, ч».'
        text = journal(user(TASK+' Исключи ботов.', provenance='real_user'),
                       user(poison, provenance='mod_prompt'),user(poison,isSidechain=True),
                       user(poison,subtype='agent_message'),user(poison,author={'name':'other'}),
                       user(poison,agentId='sub'),user(poison,provenance='goal_runtime'),
                       user(poison,promptId='no'),
                       dict(type='system',subtype='input_rejected',promptId='no'),
                       dict(type='assistant',message={'parts':[{'text':poison}]}),
                       dict(type='system',subtype='chat_compression',systemPayload={'displayText':poison}),
                       dict(type='tool_result',message={'role':'user','parts':[{'text':poison}]}),
                       dict(type='user',message={'role':'user','parts':[
                           {'text':poison,'thought':True},{'functionResponse':{'response':poison}}]}),
                       user(poison,systemPayload={'displayText':'Колонку назови «Время, ч».','hookContext':poison}))
        self.assertEqual(extract(text,None)[0], {'exclude_bots':True,'header':'Время, ч'})

    def test_range_and_negation(self):
        text = exported(user('Сделай другой отчёт. Исключи ботов.'),
                        user(TASK+' Не исключай ботов.'),user('Ботов не учитывай.'))
        self.assertFalse(extract(text,'2:2')[0]['exclude_bots'])
        self.assertTrue(extract(text,'2:3')[0]['exclude_bots'])
        for spec in ('2:1','1:4','-1','1:0','2','first:last'):
            with self.assertRaises(ValueError):
                extract(text,spec)

    def test_no_rules_borrowed_from_previous_task(self):
        text = exported(user("Учитывай ботов."), user(TASK + " Колонку назови «Прошло, ч»."))
        rules, source, _ = extract(text, None)
        self.assertEqual(rules, {"header": "Прошло, ч"})
        self.assertEqual(source["skipped"], [1])

    def test_non_rules(self):
        for correction in ('Только в этот раз учитывай ботов.', 'Сейчас учитывай ботов.',
                           'Учитывай ботов один раз.', 'В этом отчёте учитывай ботов.',
                           'Учитывай ботов?', 'Не запоминай, учитывай ботов.',
                           '> Учитывай ботов.', '```\nУчитывай ботов.\n```',
                           'This week include bots.', 'временно учитывай ботов.'):
            with self.subTest(correction=correction), self.assertRaises(ValueError):
                extract(exported(user(TASK),user(correction)),None)

    def test_fail_closed(self):
        for text in ('Рассчитай расходы, учитывай ботов.',TASK+' Исключи ботов и учитывай ботов.',
                     TASK+' Колонку назови «Рабочие часы».', TASK+' Столбец «Время, мин».',
                     TASK+' Колонку назови «=cmd, ч».',TASK+' Колонку назови «'+SECRET+'».'):
            with self.subTest(text=text), self.assertRaises(ValueError):
                extract(exported(user(text)),None)

    def test_content_only_export(self):
        text = exported(dict(type='user',message=dict(content='Weekly GitLab report. Include bots. Header "Duration, h".')))
        self.assertEqual(extract(text,None)[0],dict(exclude_bots=False,header='Duration, h'))


class TrainingTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.f = Factory(self.root)

    def test_preview_activation_and_rollback(self):
        self.f.enqueue(read_example('gitlab'))
        self.f.tick()
        previous = self.f.state()
        report = self.f.report(previous['runs'][0]['id'])
        preview = learn(self.f, DEMO)
        self.assertEqual(self.f.state(),previous)
        self.assertEqual(preview['baseline']['avg_hours'],6)
        self.assertEqual(preview['task']['expected']['merged_count'],4)
        self.assertEqual(learn(self.f, DEMO,approve=preview['approval'])['version'],2)
        new = Factory(self.root)
        data = read_example('s3')
        rid = new.enqueue(data, mode='auto')
        with new.worker():
            new.tick()
        sheet = load_workbook(BytesIO(new.report(rid))).active
        self.assertEqual(sheet['E7'].value, 'Прошло, ч')
        self.assertAlmostEqual(sheet['C4'].value,16/3)
        repeated = learn(new, DEMO)
        self.assertFalse(repeated['changed'])
        self.assertEqual(learn(new, DEMO,approve=repeated['approval'])['version'],2)
        self.assertEqual(len(new.state()['releases']),2)
        new.revise(2,version=1)
        self.assertEqual(new.report(previous['runs'][0]['id']),report)

    def test_changes_invalidate_approval(self):
        sample = read_example('gitlab')
        token = learn(self.f,DEMO,sample=sample)['approval']
        for values in (dict(turns='1:2',sample=sample),dict(sample=read_example('s3')),dict(sample=None)):
            with self.assertRaises(Conflict):
                learn(self.f,DEMO,approve=token,**values)
        with self.assertRaises(Conflict):
            learn(self.f,DEMO+'\n',sample=sample,approve=token)
        self.f.revise(1,candidate(True,'Время, ч'))
        with self.assertRaises(Conflict):
            learn(self.f,DEMO,sample=sample,approve=token)
        self.assertEqual(self.f.state()['active'],2)

    def test_parallel_publication(self):
        token = learn(self.f,DEMO)['approval']
        def apply(_):
            try:
                return learn(self.f,DEMO,approve=token)['version']
            except Conflict:
                return None
        with ThreadPoolExecutor(2) as pool:
            self.assertCountEqual(pool.map(apply,range(2)),[2,None])
        self.assertEqual(len(self.f.state()['releases']),2)

    def test_observed_tool_result(self):
        def transcript(avg,status='success',response_id='c'):
            metrics = dict(merged_count=3,missing_duration_count=1,avg_hours=avg)
            observed = dict(status='done',metrics=metrics,header=SECRET)
            call = dict(id='c',name=TOOL,args=dict(example='s3',header=SECRET))
            result = dict(id=response_id,name=TOOL,response={'output':json.dumps(observed)})
            return journal(user(TASK+' Исключи ботов.'),
                           dict(type='assistant',message=dict(parts=[dict(functionCall=call)])),
                           dict(type='tool_result',toolCallResult=dict(status=status),
                                message=dict(role='user',parts=[dict(functionResponse=result)])))
        preview = learn(self.f,transcript(6))
        self.assertEqual(preview['source']['verified_reports'],1)
        self.assertNotIn(SECRET,json.dumps(preview))
        with self.assertRaises(ValueError):
            learn(self.f,transcript(99))
        self.assertEqual(learn(self.f,transcript(99,'error'))['source']['verified_reports'],0)
        self.assertEqual(learn(self.f,transcript(99,response_id='other'))['source']['verified_reports'],0)

    def test_exported_mcp(self):
        data = dict(status="done",metrics=read_example('task')['expected'])
        tool = dict(status='completed',title=TOOL,rawInput={'example':'gitlab'},
                    content=[dict(type='content',content=dict(type='text',text=json.dumps(data)))])
        text = exported(user(TASK+' Исключи ботов.'),dict(type='tool_call',toolCall=tool))
        self.assertEqual(learn(self.f,text)['source']['verified_reports'],1)

    def test_no_session_persistence(self):
        text = exported(user(TASK+' Учитывай ботов. '+SECRET),
                        dict(type='assistant',message=dict(content=SECRET)))
        preview = learn(self.f,text)
        learn(self.f,text,approve=preview['approval'])
        self.assertNotIn(SECRET,json.dumps(preview))
        self.assertNotIn(SECRET,json.dumps(self.f.state()))
        for path in self.root.iterdir():
            if path.is_file():
                self.assertNotIn(SECRET.encode(),path.read_bytes())

    def test_cli_round_trip(self):
        path = ROOT / 'examples/nessy-session.json'
        cmd = [sys.executable,str(ROOT/'fabric.py'),'--home',str(self.root),'learn',str(path),
               '--turns','1:2','--sample',str(ROOT/'examples/s3.json')]
        result = json.loads(subprocess.check_output(cmd))
        self.assertEqual(result['source']['sample'],'provided')
        published = json.loads(subprocess.check_output(cmd+['--apply',result['approval']]))
        self.assertEqual(published['version'],2)
        self.assertEqual(self.f.state()['active'],2)
