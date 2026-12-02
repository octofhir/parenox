(ns portable.letfn)

(prn [:mutual
      (letfn [(even-side [n] (if (zero? n) :even (odd-side (- n 1))))
              (odd-side [n] (if (zero? n) :odd (even-side (- n 1))))]
        [(even-side 4) (even-side 3) (odd-side 3) (odd-side 4)])])

(defn build [offset]
  (letfn [(entry [x] (sibling x))
          (sibling [x] (fn [] (+ offset x)))]
    entry))

(let [escaped (build 40)]
  (prn [:escaped ((escaped 2)) (= escaped escaped) (not= escaped (build 40))]))

(prn [:identity (letfn [(a [] b) (b [] a)] [(= a a) (= a (b)) (= a b)])])

(let [helper :outer]
  (prn [:shadow helper
        (letfn [(call-peer [] (helper))
                (helper [] :member)
                (read-local [helper] helper)]
          [(call-peer) (read-local :parameter)])
        helper]))

(prn [:duplicates (letfn [(f [] :first) (g [] (f)) (f [] :last)] [(f) (g)])])
(prn [:arity
      (letfn [(choose
                ([] :zero)
                ([x] [:fixed x])
                ([x & xs] [:variadic x xs]))]
        [(choose) (choose 1) (choose 1 2 3)])])

(prn [:member-recur
      (letfn [(spin [n acc] (if (< 0 n) (recur (- n 1) (inc acc)) acc))
              (carry [n & xs] (if (< 0 n) (recur (- n 1) xs) xs))]
        [(spin 5000 0) (carry 3 :x :y)])])

(defn compiled-outer [n]
  (letfn [(next [x] (inc x))]
    (if (< n 3) (recur (next n)) n)))

(prn [:enclosing-recur
      (loop [n 0]
        (letfn [(next [x] (inc x))]
          (if (< n 3) (recur (next n)) n)))
      (compiled-outer 0)])
(prn [:empty (letfn [])])
