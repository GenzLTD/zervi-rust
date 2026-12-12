#!/usr/bin/env node
/**
 * jobfair-mock — 招聘会（jobfair）契约本地适配 mock 服务
 *
 * 用途：后端（looma-zervi / 106）尚未部署 jobfair 路由前，让鸿蒙端与小程序端
 * 能对同一份契约做本地适配测试。返回形状严格照
 * PlanetX-harmony/entry/src/main/ets/common/JobFairModels.ets。
 *
 * 运行：
 *   node scripts/jobfair-mock/server.js            # 默认 127.0.0.1:3399
 *   PORT=3400 node scripts/jobfair-mock/server.js
 *
 * 小程序端注入（开发者工具 Console，见 docs/handoff/jobfair-local-adaptation.md）：
 *   wx.setStorageSync('looma_dev_gateway', 'http://127.0.0.1:3399')
 *
 * 边界：仅内存态、无鉴权校验、无持久化。只做形状与流程适配，不做业务判定。
 */
'use strict'

const http = require('http')

const PORT = Number(process.env.PORT || 3399)
const HOST = process.env.HOST || '127.0.0.1'

// ---------------------------------------------------------------- 内存态
const state = {
  favorites: new Map(), // `${fav_type}:${target_id}` -> true
  applications: new Map(), // job_id -> { resume_id, at }
  onlineDoc: {
    basics: { name: '陈嘉禾', phone: '13800000001', email: 'chen@example.com', gender: '男', birthYear: '1998', city: '广州', education: '本科' },
    summary: '三年企业级前端经验，主导过多端组件库落地。',
    workExperiences: [
      { company: '南粤医疗科技', role: '前端工程师', startDate: '2022-07', endDate: '至今', content: '负责多端组件库与小程序性能治理。' },
    ],
    projectExperiences: [{ name: '招聘会双端对齐', role: 'owner', content: '统一鸿蒙与小程序 wire 契约。' }],
    educations: [{ school: '华南理工大学', degree: '本科', major: '软件工程', period: '2016-2020' }],
    certificates: [{ name: 'CET-6', note: '580' }],
  },
  onlineSavedAt: '2026-12-12T12:00:00+08:00',
  appointment: null,
}

const COMPANIES = [
  { id: 'c-ny', name: '南粤医疗科技', boothNo: 'A-12', industry: '医疗器械', city: '广州', attendance: 'online_offline' },
  { id: 'c-gz', name: '广智数据', boothNo: 'A-15', industry: '大数据', city: '广州', attendance: 'online_offline' },
  { id: 'c-sz', name: '深蓝智造', boothNo: 'B-03', industry: '智能制造', city: '深圳', attendance: 'online_offline' },
  { id: 'c-fs', name: '佛山新材料研究院', boothNo: 'B-08', industry: '新材料', city: '佛山', attendance: 'online_only' },
  { id: 'c-dg', name: '东岸供应链', boothNo: 'C-01', industry: '供应链', city: '东莞', attendance: 'online_only' },
  { id: 'c-zh', name: '珠海芯桥', boothNo: 'C-06', industry: '集成电路', city: '珠海', attendance: 'online_offline' },
]

const JOBS = [
  { id: 'j-1001', title: '前端工程师', companyId: 'c-ny', companyName: '南粤医疗科技', salary: '18-28K', location: '广州', education: '本科', tags: ['双休', '五险一金'], attendance: 'online_offline', boothNo: 'A-12' },
  { id: 'j-1002', title: 'Flutter 开发工程师', companyId: 'c-ny', companyName: '南粤医疗科技', salary: '20-30K', location: '广州', education: '本科', tags: ['弹性工作'], attendance: 'online_offline', boothNo: 'A-12' },
  { id: 'j-1003', title: '数据开发工程师', companyId: 'c-gz', companyName: '广智数据', salary: '16-25K', location: '广州', education: '本科', tags: ['餐补'], attendance: 'online_offline', boothNo: 'A-15' },
  { id: 'j-1004', title: '算法工程师（NLP）', companyId: 'c-gz', companyName: '广智数据', salary: '25-40K', location: '广州', education: '硕士', tags: ['股票期权'], attendance: 'online_only', boothNo: 'A-15' },
  { id: 'j-1005', title: '嵌入式软件工程师', companyId: 'c-sz', companyName: '深蓝智造', salary: '15-24K', location: '深圳', education: '本科', tags: ['包住'], attendance: 'online_offline', boothNo: 'B-03' },
  { id: 'j-1006', title: '材料研发工程师', companyId: 'c-fs', companyName: '佛山新材料研究院', salary: '14-22K', location: '佛山', education: '硕士', tags: ['科研平台'], attendance: 'online_only', boothNo: 'B-08' },
  { id: 'j-1007', title: '供应链管培生', companyId: 'c-dg', companyName: '东岸供应链', salary: '8-12K', location: '东莞', education: '本科', tags: ['轮岗培养'], attendance: 'online_only', boothNo: 'C-01' },
  { id: 'j-1008', title: '数字 IC 设计工程师', companyId: 'c-zh', companyName: '珠海芯桥', salary: '22-35K', location: '珠海', education: '硕士', tags: ['项目奖金'], attendance: 'online_offline', boothNo: 'C-06' },
  { id: 'j-1009', title: '测试开发工程师', companyId: 'c-gz', companyName: '广智数据', salary: '13-20K', location: '广州', education: '本科', tags: ['双休'], attendance: 'online_offline', boothNo: 'A-15' },
  { id: 'j-1010', title: '产品经理（医疗方向）', companyId: 'c-ny', companyName: '南粤医疗科技', salary: '17-26K', location: '广州', education: '本科', tags: ['行业赛道'], attendance: 'online_offline', boothNo: 'A-12' },
  { id: 'j-1011', title: '设备运维工程师', companyId: 'c-sz', companyName: '深蓝智造', salary: '9-14K', location: '深圳', education: '大专', tags: ['驻场补贴'], attendance: 'online_offline', boothNo: 'B-03' },
  { id: 'j-1012', title: '工艺工程师', companyId: 'c-fs', companyName: '佛山新材料研究院', salary: '12-18K', location: '佛山', education: '本科', tags: ['住宿'], attendance: 'online_only', boothNo: 'B-08' },
]

const SESSIONS = [
  { id: 's-1', venue: '1 号馆 主会场', date: '2026-12-20', timeSlot: '09:00-12:00', capacity: 200, remaining: 68, deadline: '2026-12-18 18:00', status: 'open' },
  { id: 's-2', venue: '2 号馆 医疗专场', date: '2026-12-20', timeSlot: '13:30-17:00', capacity: 120, remaining: 0, deadline: '2026-12-18 18:00', status: 'closed' },
  { id: 's-3', venue: '1 号馆 制造业专场', date: '2026-12-21', timeSlot: '09:30-16:00', capacity: 150, remaining: 121, deadline: '2026-12-19 18:00', status: 'open' },
]

const RECORDS = [
  { id: 'sr-1', recordType: 'score', summary: '在线简历评分 82 分（项目经历扣分）', createdAt: '2026-12-11T10:20:00+08:00' },
  { id: 'sr-2', recordType: 'match', summary: '与「前端工程师」匹配度 76%', createdAt: '2026-12-11T10:25:00+08:00' },
  { id: 'sr-3', recordType: 'appointment', summary: '已预约 12-20 上午 1 号馆主会场', createdAt: '2026-12-11T11:02:00+08:00' },
]

const ATTACHMENTS = [
  { id: 'r-1', fileName: '陈嘉禾-前端-2026.pdf', fileType: 'pdf', fileSize: 318420, parseStatus: 'parsed', uploadedAt: '2026-12-10T09:12:00+08:00' },
  { id: 'r-2', fileName: '陈嘉禾-项目作品集.docx', fileType: 'docx', fileSize: 1048576, parseStatus: 'pending', uploadedAt: '2026-12-11T20:31:00+08:00' },
]

// ---------------------------------------------------------------- 工具
const json = (res, code, body) => {
  const buf = Buffer.from(JSON.stringify(body))
  res.writeHead(code, {
    'Content-Type': 'application/json; charset=utf-8',
    'Content-Length': buf.length,
    'Access-Control-Allow-Origin': '*',
    'Access-Control-Allow-Headers': '*',
    'Access-Control-Allow-Methods': 'GET,POST,PUT,DELETE,OPTIONS',
  })
  res.end(buf)
}

const readBody = (req) => new Promise((resolve) => {
  const chunks = []
  req.on('data', (c) => chunks.push(c))
  req.on('end', () => {
    const raw = Buffer.concat(chunks).toString('utf8')
    try { resolve(raw ? JSON.parse(raw) : {}) } catch { resolve({ __raw: raw }) }
  })
})

const counts = (items) => ({
  online_offline: items.filter((i) => i.attendance === 'online_offline').length,
  online_only: items.filter((i) => i.attendance === 'online_only').length,
})

const withFavorite = (job) => ({
  ...job,
  favorite: state.favorites.has(`job:${job.id}`),
  applied: state.applications.has(job.id),
})

const paged = (items, query, key, extra = {}) => {
  const page = Math.max(1, Number(query.get('page') || 1))
  const size = Math.max(1, Number(query.get('page_size') || query.get('size') || 20))
  const start = (page - 1) * size
  const slice = items.slice(start, start + size)
  return { [key]: slice, total: items.length, page, size, has_more: start + size < items.length, ...extra }
}

// ---------------------------------------------------------------- 路由
const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, `http://${req.headers.host || HOST}`)
  const path = url.pathname.replace(/\/+$/, '') || '/'
  const q = url.searchParams
  const m = req.method.toUpperCase()
  console.log(`[mock] ${m} ${url.pathname}${url.search}`)

  if (m === 'OPTIONS') return json(res, 204, {})

  // 复位口（本地适配用：清收藏/投递/预约，不动在线简历）
  if (path === '/__reset' && (m === 'POST' || m === 'GET')) {
    state.favorites.clear()
    state.applications.clear()
    state.appointment = null
    return json(res, 200, { ok: true })
  }

  // 健康检查
  if (path === '/health') return json(res, 200, { status: 'ok', service: 'jobfair-mock', deploy_track: 'mock' })

  // US1 短信验证码
  if (path === '/v1/auth/sms/send-code' && m === 'POST') return json(res, 200, { ok: true, ttl: 60 })
  if (path === '/v1/auth/sms/login' && m === 'POST') {
    const body = await readBody(req)
    if (!body.phone || !body.code) return json(res, 400, { error: 'phone_and_code_required' })
    return json(res, 200, { access_token: 'mock.jobfair.token', token_type: 'Bearer', expires_in: 7200, user: { id: 'u-mock', phone: body.phone } })
  }

  // US2 岗位列表
  if (path === '/v1/jobs/list' && m === 'GET') {
    const kw = (q.get('keyword') || '').trim()
    const att = q.get('attendance') || ''
    let items = JOBS
    if (kw) items = items.filter((j) => j.title.includes(kw) || j.companyName.includes(kw))
    if (att) items = items.filter((j) => j.attendance === att)
    const page = paged(items.map(withFavorite), q, 'jobs', { counts: counts(JOBS) })
    return json(res, 200, page)
  }

  // US3 企业列表
  if (path === '/v1/companies' && m === 'GET') {
    const kw = (q.get('keyword') || '').trim()
    const att = q.get('attendance') || ''
    let items = COMPANIES
    if (kw) items = items.filter((c) => c.name.includes(kw) || c.boothNo.includes(kw))
    if (att) items = items.filter((c) => c.attendance === att)
    const mapped = items.map((c) => ({
      ...c,
      jobCount: JOBS.filter((j) => j.companyId === c.id).length,
      favorite: state.favorites.has(`company:${c.id}`),
    }))
    return json(res, 200, paged(mapped, q, 'companies', { counts: counts(COMPANIES) }))
  }

  // US3 企业 → 岗位联动
  let mm = path.match(/^\/v1\/companies\/([^/]+)\/jobs$/)
  if (mm && m === 'GET') {
    const cid = decodeURIComponent(mm[1])
    const items = JOBS.filter((j) => j.companyId === cid).map(withFavorite)
    return json(res, 200, paged(items, q, 'jobs', { counts: counts(JOBS.filter((j) => j.companyId === cid)) }))
  }

  // 岗位详情（含投递/收藏态）
  mm = path.match(/^\/v1\/jobs\/([^/]+)$/)
  if (mm && m === 'GET') {
    const id = decodeURIComponent(mm[1])
    const job = JOBS.find((j) => j.id === id)
    if (!job) return json(res, 404, { error: 'job_not_found' })
    return json(res, 200, { ...withFavorite(job), description: `${job.companyName} 招聘 ${job.title}，展位 ${job.boothNo}。` })
  }

  // 收藏：幂等切换 + 列表
  if (path === '/v1/favorites' && m === 'POST') {
    const body = await readBody(req)
    const favType = body.fav_type
    const targetId = body.target_id
    if (!favType || !targetId) return json(res, 400, { error: 'fav_type_and_target_id_required' })
    const key = `${favType}:${targetId}`
    if (state.favorites.has(key)) state.favorites.delete(key)
    else state.favorites.set(key, true)
    return json(res, 200, { favorited: state.favorites.has(key) })
  }
  if (path === '/v1/favorites' && m === 'GET') {
    const only = q.get('fav_type')
    const rows = []
    for (const key of state.favorites.keys()) {
      const [favType, targetId] = key.split(':')
      if (only && favType !== only) continue
      if (favType === 'job') {
        const j = JOBS.find((x) => x.id === targetId)
        if (j) rows.push({ favType, targetId, title: j.title, subtitle: `${j.companyName} · ${j.salary}`, createdAt: '2026-12-12T10:00:00+08:00' })
      } else {
        const c = COMPANIES.find((x) => x.id === targetId)
        if (c) rows.push({ favType, targetId, title: c.name, subtitle: `展位 ${c.boothNo} · ${c.industry}`, createdAt: '2026-12-12T10:00:00+08:00' })
      }
    }
    return json(res, 200, { favorites: rows, total: rows.length })
  }

  // 投递（既有端点）
  if (path === '/v1/application' && m === 'POST') {
    const body = await readBody(req)
    if (!body.job_id) return json(res, 400, { error: 'job_id_required' })
    const existed = state.applications.has(body.job_id)
    state.applications.set(body.job_id, { resume_id: body.resume_id || null, at: Date.now() })
    return json(res, 200, { already_exists: existed, id: `app-${body.job_id}` })
  }
  if (path === '/v1/application' && m === 'GET') {
    const rows = [...state.applications.entries()].map(([jobId, v]) => {
      const j = JOBS.find((x) => x.id === jobId) || {}
      return { id: `app-${jobId}`, job_id: jobId, title: j.title || '', companyName: j.companyName || '', resume_id: v.resume_id, createdAt: new Date(v.at).toISOString() }
    })
    return json(res, 200, { applications: rows, total: rows.length })
  }

  // US4/US8 在线简历
  if (path === '/v1/resume/online' && m === 'GET') {
    return json(res, 200, { doc: state.onlineDoc, lastSavedAt: state.onlineSavedAt })
  }
  if (path === '/v1/resume/online' && m === 'PUT') {
    const body = await readBody(req)
    if (!body.doc || typeof body.doc !== 'object') return json(res, 400, { error: 'doc_required' })
    state.onlineDoc = body.doc
    state.onlineSavedAt = new Date().toISOString()
    return json(res, 200, { ok: true, lastSavedAt: state.onlineSavedAt })
  }

  // 简历评分
  if (path === '/v1/resume/score' && m === 'POST') {
    const body = await readBody(req)
    const source = body.source || 'online'
    if (!['online', 'attachment'].includes(source)) return json(res, 400, { error: 'invalid_source' })
    return json(res, 200, {
      score: 82,
      dimensions: [
        { name: '基本信息完整度', score: 92, comment: '联系方式齐全' },
        { name: '工作经历', score: 84, comment: '缺少量化结果' },
        { name: '项目经历', score: 74, comment: '建议补充个人贡献' },
        { name: '教育背景', score: 88, comment: '专业对口' },
      ],
      suggestions: ['项目经历补充可量化指标', '工作经历按 STAR 重写', '补一条与目标岗位相关的技能'],
    })
  }

  // AI 润色
  if (path === '/v1/resume/improve' && m === 'POST') {
    const body = await readBody(req)
    const text = String(body.text || '')
    return json(res, 200, { text: text ? `${text}（已润色：突出量化成果与个人贡献）` : '（无原文，未润色）' })
  }

  // US5 附件简历
  if (path === '/v1/resume/list' && m === 'GET') return json(res, 200, { resumes: ATTACHMENTS, total: ATTACHMENTS.length })
  mm = path.match(/^\/v1\/resume\/([^/]+)$/)
  if (mm && m === 'DELETE') {
    const id = decodeURIComponent(mm[1])
    const i = ATTACHMENTS.findIndex((x) => x.id === id)
    if (i < 0) return json(res, 404, { error: 'resume_not_found' })
    ATTACHMENTS.splice(i, 1)
    return json(res, 200, { ok: true })
  }

  // US7 预约
  if (path === '/v1/appointments/sessions' && m === 'GET') return json(res, 200, { sessions: SESSIONS, total: SESSIONS.length })
  if (path === '/v1/appointments' && m === 'POST') {
    const body = await readBody(req)
    const s = SESSIONS.find((x) => x.id === body.session_id)
    if (!s) return json(res, 404, { error: 'session_not_found' })
    if (s.status !== 'open' || s.remaining <= 0) return json(res, 409, { error: 'session_closed' })
    s.remaining -= 1
    state.appointment = {
      id: 'ap-1', role: body.role || '求职者', sessionId: s.id,
      sessionLabel: `${s.venue} ${s.date} ${s.timeSlot}`, submittedAt: new Date().toISOString(),
    }
    return json(res, 200, { record: state.appointment })
  }
  if (path === '/v1/appointments/mine' && m === 'GET') {
    if (!state.appointment) return json(res, 200, { record: null })
    return json(res, 200, { record: state.appointment })
  }

  // US9 服务记录 + 反馈
  if (path === '/v1/service-records' && m === 'GET') {
    const only = q.get('type')
    const rows = only ? RECORDS.filter((r) => r.recordType === only) : RECORDS
    return json(res, 200, { records: rows, total: rows.length })
  }
  if (path === '/v1/feedback' && m === 'POST') {
    const body = await readBody(req)
    if (!String(body.content || '').trim()) return json(res, 400, { error: 'content_required' })
    return json(res, 200, { ok: true, id: `fb-${Date.now()}` })
  }

  // US10 AI 职业指导
  if (path === '/v1/ask' && m === 'POST') {
    const body = await readBody(req)
    const question = String(body.question || body.q || '')
    return json(res, 200, { answer: `（mock）关于「${question}」：建议先明确目标岗位，再对齐简历里的项目成果。` })
  }

  return json(res, 404, { error: 'not_found', path })
})

server.listen(PORT, HOST, () => {
  console.log(`[jobfair-mock] listening on http://${HOST}:${PORT}`)
  console.log('[jobfair-mock] 小程序注入：wx.setStorageSync(\'looma_dev_gateway\', \'http://' + HOST + ':' + PORT + '\')')
})
