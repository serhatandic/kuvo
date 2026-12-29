//! Vary attachment independently of the holder's order. Nothing can arrive
//! after process exit, but the reader can still attach after that last frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step { Ask, Answer, Child, Finish, Exit, Attach }

pub fn orders(events: &[Step]) -> Vec<Vec<Step>> {
    fn permute(rest: &mut [Step], prefix: &mut Vec<Step>, all: &mut Vec<Vec<Step>>) {
        if rest.is_empty() {
            let mut wire = prefix.clone();
            wire.push(Step::Exit);
            for at in (0..=wire.len()).rev() {
                let mut order = wire.clone();
                order.insert(at, Step::Attach);
                all.push(order);
            }
        }
        for i in 0..rest.len() {
            rest.swap(0, i);
            prefix.push(rest[0]);
            permute(&mut rest[1..], prefix, all);
            prefix.pop();
            rest.swap(0, i);
        }
    }
    let mut all = vec![];
    permute(&mut events.to_vec(), &mut vec![], &mut all);
    all
}
