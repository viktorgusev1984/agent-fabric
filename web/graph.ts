type Step = {id:string;op:string;sources:string[]};
export type TeamEvent = {
  from:string;to:string|null;tool:string;status:string;task?:string;state?:string;
};
type Node = Step & {column:number;row:number};
export function layout(steps:Step[]){
  const nodes=new Map<string,Node>();
  const heights:number[]=[];
  function add(step:Step,column:number){
    const row=heights[column]??0;
    heights[column]=row+1;
    nodes.set(step.id,{...step,column,row});
  }
  for(const s of steps){
    for(const id of s.sources) if(!nodes.has(id)) add({id,op:'Вход',sources:[]},0);
    add(s,Math.max(0,...s.sources.map(id=>nodes.get(id)!.column))+1);
  }
  return {nodes,heights};
}

export function graph(root:HTMLElement,steps:Step[],onSelect:(step:Step)=>void){
  const {nodes,heights}=layout(steps);
  const height=Math.max(...heights)*84;
  const width=heights.length*190-40;
  const frame=document.createElement('div');
  frame.className='flow';
  frame.style.width=width+'px';
  frame.style.height=height+'px';
  const ns='http://www.w3.org/2000/svg';
  const lines=document.createElementNS(ns,'svg');
  lines.setAttribute('width',String(width));
  lines.setAttribute('height',String(height));
  lines.setAttribute('aria-hidden','true');
  frame.append(lines);
  const x=(n:Node)=>n.column*190;
  const y=(n:Node)=>height*(n.row+0.5)/heights[n.column];
  for(const node of nodes.values()){
    const button=document.createElement('button');
    button.style.left=x(node)+'px';
    button.style.top=(y(node)-30)+'px';
    button.textContent=node.id+'\n'+node.op;
    button.title=node.sources.join(' + ')+' → '+node.id;
    button.onclick=()=>onSelect(node);
    frame.append(button);
    for(const source of node.sources){
      const from=nodes.get(source)!;
      const line=document.createElementNS(ns,'path');
      const a=x(from)+150,b=x(node),end=y(node);
      const route=node.column===from.column+1
        ? 'C'+(a+20)+' '+y(from)+' '+(b-20)+' '+end+' '+b+' '+end
        : 'H'+(a+14)+' V4 H'+(b-16)+' V'+end+' H'+b;
      line.setAttribute('d','M'+a+' '+y(from)+route+' l-6 -4 m6 4 l-6 4');
      lines.append(line);
    }
  }
  root.replaceChildren(frame);
}

export function interactions(root:HTMLElement,events:TeamEvent[]){
  root.replaceChildren();
  if(!events.length)return;
  const title=document.createElement('strong');
  title.textContent='Teams · события журнала ('+events.length+(events.length===500?'+':'')+')';
  root.append(title);
  const rows=document.createElement('div');
  rows.className='choices';
  const states:Record<string,string>={ok:'Выполнено',error:'Ошибка',cancelled:'Прервано',unknown:'Нет статуса'};
  for(const event of events){
    const row=document.createElement('div');
    row.className='interaction';
    for(const label of [event.from,[event.tool,event.task && '#'+event.task,event.state].filter(Boolean).join(' · ')+' →',event.to||'?',states[event.status]]){
      const cell=document.createElement('span');
      cell.textContent=label;
      row.append(cell);
    }
    if(event.status==='error')row.className+=' danger';
    rows.append(row);
  }
  root.append(rows);
}
