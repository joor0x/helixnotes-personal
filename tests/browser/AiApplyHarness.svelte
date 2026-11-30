<script lang="ts">
	import { tick } from 'svelte';
	import Editor from '../../src/lib/components/Editor.svelte';
	import { appConfig, activeNote, activeNotePath, editorDirty, readOnly, sourceMode } from '../../src/lib/stores/app';
	import type { AppConfig, NoteContent } from '../../src/lib/types';
	let editor=$state<Editor>();
	const body='# Restaurante Abarka Barcelona\n\nRestaurant Abarka barcelona. menjar africazep\n';
	let note:NoteContent={path:'/vault/Idees.md',meta:{id:'stable-id',title:'Idees',tags:[],pinned:false,created:'2026-01-01T00:00:00Z',modified:'2026-01-01T00:00:00Z'},content:body,raw:'---\nid: stable-id\ntitle: Idees\n---\n'+body};
	appConfig.set({active_vault:'/vault',vaults:[{path:'/vault',name:'Work'}],hide_title_in_body:false,title_mode:'input',show_line_numbers:false,default_view_mode:true,new_note_editor_mode:'rich',ai_provider:'claude_cli',ai_model:'',languagetool_enabled:true,enable_wiki_links:true} as AppConfig);
	activeNote.set(structuredClone(note));activeNotePath.set(note.path);editorDirty.set(false);sourceMode.set(false);
	const calls:{command:string;args:any}[]=[];
	const callbacks=new Map<number,(e:any)=>void>();let nextId=1;let aiHandler=0;let lastRequest='';
	const internals=(window as any).__TAURI_INTERNALS__;
	internals.transformCallback=(cb:(e:any)=>void)=>{const id=nextId++;callbacks.set(id,cb);return id;};
	internals.invoke=async(command:string,args:any)=>{
		calls.push({command,args});
		if(command==='plugin:event|listen'){if(args.event==='ai-stream')aiHandler=args.handler;return args.handler;}
		if(command.startsWith('plugin:'))return;
		if(command==='read_note')return structuredClone(note);
		if(command==='save_note'){note={...note,meta:args.meta,content:args.body,raw:'---\nid: stable-id\ntitle: Idees\n---\n'+args.body};return structuredClone(note);}
		if(command==='create_version')return;
		if(command==='languagetool_check')return [{offset:args.data.indexOf('africazep'),length:9,message:'typo',shortMessage:'',replacements:['africa'],ruleId:'X',issueType:'misspelling'}];
		if(command==='list_note_titles'||command==='get_note_titles')return [];
		if(command==='ai_ask'){lastRequest=args.requestId;return;}
		return null;
	};
	let initialized=false;
	$effect(()=>{if(editor&&!initialized){initialized=true;editor.loadNote(note.path,note.content);void tick().then(()=>{readOnly.set(false);});}});
	Object.assign(window,{aiFixture:{
		open:()=>editor?.triggerAiMenu(),
		stream:(text:string)=>{const cb=callbacks.get(aiHandler)!;cb({event:'ai-stream',id:1,payload:{request_id:lastRequest,event_type:'text',text}});cb({event:'ai-stream',id:1,payload:{request_id:lastRequest,event_type:'done'}});},
		body:()=>editor?.getCurrentBody(),calls:()=>calls.map(c=>c.command),
	}});
</script>
<main><Editor bind:this={editor}/></main>
<style>:global(body){margin:0;}main{height:100vh;}</style>
