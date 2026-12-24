import json
import os
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest.mock import patch

from agent_catalog import Catalog
from agent_llm import Provider, parse_object, prepare
from agent_plan import validate, execute, bounded
from engine import Conflict, Factory
from releases import ROOT


EXAMPLES = ROOT / 'examples/agents'
SESSION = (EXAMPLES / 'tickets-session.json').read_text()
INPUTS = json.loads((EXAMPLES / 'tickets-input.json').read_text())
ENV = dict(FABRIC_LLM_MODEL='', FABRIC_LLM_BASE_URL='', FABRIC_LLM_API_KEY='')


def plan(name='tickets'):
    return json.loads((EXAMPLES / f'{name}-plan.json').read_text())


class Plans(unittest.TestCase):
    def test_graph_boundaries(self):
        for change in (dict(op='shell'), dict(command='ignored'), dict(id='tickets'),
                       dict(sources=['urgent']), dict(sources=['total']), dict(evidence=[3]),
                       dict(sources=['tickets', 'tickets']), dict(evidence=[True]),
                       dict(op='filter', value={'field':0}), dict(op='pick')):
            with self.subTest(change=change), self.assertRaises(ValueError):
                data = plan()
                data['steps'][0].update(change)
                validate(data, {1, 2})
        for change in (dict(output='total'), dict(example={'tickets':'string'}),
                       dict(inputs=plan()['inputs'] * 2), dict(unsupported=['live data'])):
            with self.assertRaises(ValueError):
                validate({**plan(), **change}, {1, 2})
        data = plan()
        data['steps'][-1]['sources'] = ['total']
        with self.assertRaises(ValueError):
            validate(data, {1, 2})

    def test_limits_and_templates(self):
        for raw in ['{"x":0,"x":1}', '{"y":NaN}', '[]', 'prose']:
            with self.assertRaises(ValueError):
                parse_object(raw)
        for data in ['x' * 140000, float('inf'), json.loads('['*20 + '0' + ']'*20)]:
            with self.assertRaises(ValueError):
                bounded(data)
        for template in ['{{summary}}', '{{title.__class__}} {{summary}}', '{{title}} {{summary}} {{unknown}}']:
            data = plan('meeting')
            data['steps'][-1]['template'] = template
            with self.assertRaises(ValueError):
                validate(data, {1, 2})

    def test_aggregation_and_types(self):
        p = plan()
        p['steps'] = [dict(id=i, op=op, sources=[src], evidence=[1], **args)
                      for i,op,src,args in [
                          ('ordered','sort','tickets',{'field':'v'}),
                          ('values','pluck','ordered',{'field':'v'}),
                          ('distinct','unique','values',{}),
                          ('total','sum','distinct',{}),
                          ('merged','bundle','total',{}),
                          ('summary','pick','merged',{'field':'total'})]]
        graph = validate(p, {1})
        self.assertEqual(execute(graph, {'tickets':[{'v':3},{'v':2},{'v':3}]})['result'], 5)
        for values in [None, {}, {'tickets':[], 'extra':True}, {'tickets':True},
                       {'tickets':[{}]}, {'tickets':[{'v':True}]}]:
            with self.assertRaises(ValueError):
                execute(graph, values)

    def test_context_projection(self):
        user = dict(type='user', message={'role':'user','content':'expanded private data'},
                    systemPayload={'displayText':'Summarize notes'})
        answer = dict(type='assistant', message={'role':'assistant','parts':[
            {'text':'reasoning', 'thought':True}, {'text':'visible'},
            {'functionCall':{'name':'read_file', 'args':{'file':'hidden'}}},
            {'functionResponse':{'name':'read_file','response':'hidden'}}]})
        session = json.dumps(dict(sessionId='unused',messages=[user, answer]))
        data = json.loads(prepare(session)[1][1]['content'])
        self.assertEqual(data, [dict(turn=1, owner='Summarize notes', tools=['read_file'])])
        self.assertEqual(json.loads(prepare(session, replies=True)[1][1]['content']),
                         [dict(**data[0], assistant=['visible'])])
        for text in ['password=hunter-example', 'x'*50000]:
            with self.assertRaises(ValueError):
                prepare(session.replace('Summarize notes',text))
        with self.assertRaises(ValueError):
            prepare(SESSION, '3:3')
        self.assertEqual(prepare(SESSION, '2:3')[0]['turns'], [2])


class CatalogTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.dict(os.environ, ENV))
        self.home = self.enterContext(tempfile.TemporaryDirectory())
        self.factory = Factory(self.home)
        self.catalog = Catalog(self.factory)
        self.review = self.catalog.preview('urgent', SESSION)

    def test_cli_round_trip(self):
        def cli(*args):
            return json.loads(subprocess.check_output([sys.executable, ROOT/'fabric.py',
                                                       '--home', self.home, *args]))
        args = ['generate', 'urgent', EXAMPLES/'tickets-session.json']
        self.assertEqual(cli(*args)['source']['skipped'], [3])
        self.assertEqual(cli('agents'), [])
        pid = cli(*args, '--response', EXAMPLES/'tickets-plan.json')['id']
        trial = cli('trial',pid)
        self.assertEqual(trial['result']['total'], 1)
        cli('publish',pid,'--approve',trial['approval'])
        result = cli('invoke','urgent',EXAMPLES/'tickets-input.json','--expected',pid)
        self.assertEqual(result['result'], {'total':3,'by_team':{'North':2,'South':1}})

    def test_trial_and_cas(self):
        catalog = self.catalog
        before = self.factory.state()['releases']
        pid = catalog.draft(self.review, response=plan())['id']
        other = catalog.draft(self.review, response={**plan(), 'name':'Other'})['id']
        self.assertEqual(catalog.draft(self.review, response=plan())['id'], pid)
        with self.assertRaises(KeyError):
            catalog.run('urgent', INPUTS)
        with self.assertRaises(ValueError):
            catalog.trial(pid, {'tickets':[{}]})
        with self.assertRaises(Conflict):
            catalog.publish(pid, '')
        old = catalog.trial(pid)['approval']
        new = catalog.trial(pid, INPUTS)['approval']
        with self.assertRaises(Conflict):
            catalog.publish(pid, old)
        self.assertEqual(catalog.publish(pid,new)['revision'], 1)
        self.assertEqual(catalog.publish(pid,new)['revision'], 1)
        with self.assertRaises(Conflict):
            catalog.publish(other,catalog.trial(other)['approval'])
        with self.assertRaises(Conflict):
            catalog.run('urgent', INPUTS, expected=other)
        latest = catalog.draft(catalog.preview('urgent', SESSION),response=plan())['id']
        self.assertEqual(catalog.publish(latest,catalog.trial(latest)['approval'])['revision'], 2)
        self.assertFalse(catalog.show(pid)['active'])
        self.assertEqual(self.factory.state()['releases'], before)

    def test_plan_privacy_and_integrity(self):
        pid = self.catalog.draft(self.review,response=plan())['id']
        self.catalog.trial(pid, INPUTS)
        with self.factory.tx() as db:
            dump = '\n'.join(db.iterdump())
            self.assertNotIn('North',dump)
            self.assertNotIn('Бери на вход',dump)
            db.execute("UPDATE agent_plans SET doc=? WHERE id=?", (b'{}',pid))
        with self.assertRaises(Conflict):
            self.catalog.trial(pid)

    def test_refuse_unusable_drafts(self):
        with self.assertRaises(ValueError):
            self.catalog.draft(self.review, consent=self.review['fingerprint'])
        for data in (plan('meeting'), {**plan(), 'purpose':'API_KEY=example-only'}):
            with self.assertRaises(ValueError):
                self.catalog.draft(self.review, response=data)
        self.assertEqual(self.catalog.list(), [])
        with self.assertRaises(ValueError):
            self.catalog.preview('weekly-report', SESSION)


class ProviderTests(unittest.TestCase):
    def setUp(self):
        self.calls = []
        self.answers = []
        calls, answers = self.calls, self.answers

        class Endpoint(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                raw = self.rfile.read(int(self.headers['content-length']))
                calls.append((self.path, self.headers.get('Authorization'), json.loads(raw)))
                status, content, finish = answers.pop(0)
                self.send_response(status)
                self.send_header('Content-Type','application/json')
                self.end_headers()
                self.wfile.write(json.dumps({'choices':[{'finish_reason':finish,
                    'message':{'content':content}}]}).encode())

        server = self.enterContext(ThreadingHTTPServer(('127.0.0.1',0), Endpoint))
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(thread.join, 3)
        self.addCleanup(server.shutdown)
        self.base = f'http://127.0.0.1:{server.server_port}/v1'
        self.enterContext(patch.dict(os.environ, FABRIC_LLM_BASE_URL=self.base,
                                     FABRIC_LLM_MODEL='local-test',FABRIC_LLM_API_KEY='test-only'))
        self.catalog = Catalog(Factory(self.enterContext(tempfile.TemporaryDirectory())))
        self.review = self.catalog.preview('minutes', (EXAMPLES/'meeting-session.json').read_text())

    def test_generate_infer_and_pin(self):
        self.answers.extend([(200, json.dumps(plan('meeting')), 'stop'),
                             (200,'Выбрали макет.', 'stop'), (200,'Дата открыта.', 'stop')])
        with self.assertRaises(Conflict):
            self.catalog.draft(self.review,consent='wrong')
        self.assertFalse(self.calls)
        doc = self.catalog.draft(self.review,consent=self.review['fingerprint'])
        pid = doc['id']
        path, key, request = self.calls[0]
        self.assertEqual((path,key), ('/v1/chat/completions','Bearer test-only'))
        self.assertEqual(request['messages'],self.review['messages'])
        self.assertEqual(request['response_format'],{'type':'json_object'})
        self.assertNotIn('test-only',json.dumps(doc))
        with self.assertRaises(ValueError):
            self.catalog.trial(pid)
        trial = self.catalog.trial(pid, send=True)
        self.assertEqual(trial['result'],'Встреча редакции\nВыбрали макет.')
        self.catalog.publish(pid,trial['approval'])
        with patch.dict(os.environ,FABRIC_LLM_MODEL='other'):
            with self.assertRaises(Conflict):
                self.catalog.run('minutes',plan('meeting')['example'],send=True)
        inputs = {'title':'{{summary}}','notes':'Ждём дату'}
        r = self.catalog.run('minutes',inputs,send=True)
        self.assertEqual(r['result'],'{{summary}}\nДата открыта.')
        self.assertEqual(len(self.calls),3)
        inference = self.calls[-1][2]
        self.assertNotIn('response_format',inference)
        self.assertEqual(json.loads(inference['messages'][1]['content']),{'notes':'Ждём дату'})

    def test_provider_failures(self):
        for status, content, finish in [(302,'redirect','stop'), (401,'denied','stop'),
                (200,'not JSON','stop'),(200,'{}','length'), (200,'{"op":"exec"}','stop')]:
            self.answers.append((status,content,finish))
            with self.assertRaises(ValueError) as err:
                self.catalog.draft(self.review, consent=self.review['fingerprint'])
            self.assertNotIn('test-only', str(err.exception))
        self.assertEqual(len(self.calls),5)
        self.assertEqual(self.catalog.list(),[])

    def test_filter_before_inference(self):
        for value in [dict(text='{"password":"example"}'), dict(api_key="example")]:
            with self.assertRaisesRegex(ValueError, "секрет"):
                Provider.configured().infer('Summarize', value, 'text')
        with patch.dict(os.environ, FABRIC_LLM_API_KEY='example\nkey'):
            with self.assertRaises(ValueError) as err:
                Provider.configured().generate(self.review['messages'])
            self.assertNotIn('example', str(err.exception))
        self.assertFalse(self.calls)

    def test_invalid_configuration(self):
        for base in ['http://example.org','https://user@example.org','https://example.org/?key=x']:
            with patch.dict(os.environ,FABRIC_LLM_BASE_URL=base), self.assertRaises(ValueError):
                Provider.configured()
