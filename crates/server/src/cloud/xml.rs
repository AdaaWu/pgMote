//! 把 AWS 的 XML 回應讀成樹

use quick_xml::{Reader, events::Event};

const MAX_DEPTH: usize = 32;

#[derive(Debug, Default)]
pub struct Node {
    name: String,
    text: String,
    children: Vec<Node>,
}

impl Node {
    pub fn parse(body: &[u8]) -> Option<Node> {
        let mut reader = Reader::from_str(std::str::from_utf8(body).ok()?);
        let mut open = vec![Node::default()];
        loop {
            match reader.read_event().ok()? {
                Event::Start(tag) if open.len() < MAX_DEPTH => {
                    open.push(Node { name: tag.local_name().as_ref().to_owned(), ..Node::default() });
                }
                Event::Start(_) => return None,
                Event::Empty(tag) => {
                    let node = Node { name: tag.local_name().as_ref().to_owned(), ..Node::default() };
                    open.last_mut()?.children.push(node);
                }
                Event::End(_) => {
                    let done = open.pop()?;
                    open.last_mut()?.children.push(done);
                }
                Event::Text(text) => open.last_mut()?.text.push_str(&text.xml10_content()),
                Event::GeneralRef(entity) => {
                    let letter = match entity.resolve_char_ref().ok()? {
                        Some(letter) => letter,
                        None => match &*entity.xml10_content() {
                            "amp" => '&',
                            "lt" => '<',
                            "gt" => '>',
                            "quot" => '"',
                            "apos" => '\'',
                            _ => return None,
                        },
                    };
                    open.last_mut()?.text.push(letter);
                }
                Event::Eof => break,
                _ => {}
            }
        }
        open.pop().filter(|_| open.is_empty())?.children.pop()
    }

    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|node| node.name == name)
    }

    /// 用斜線分隔的路徑往下找
    pub fn at(&self, path: &str) -> Option<&Node> {
        path.split('/').try_fold(self, |node, name| node.child(name))
    }

    /// 路徑上的文字；空白當成沒有
    pub fn text(&self, path: &str) -> Option<&str> {
        self.at(path).map(|node| node.text.trim()).filter(|text| !text.is_empty())
    }

    /// 清單裡的每一項
    pub fn items(&self, path: &str) -> impl Iterator<Item = &Node> {
        self.at(path).into_iter().flat_map(|node| &node.children)
    }

    pub fn into_child(self, name: &str) -> Option<Node> {
        self.children.into_iter().find(|node| node.name == name)
    }
}
