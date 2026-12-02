(ns portable.anonymous)

(prn [:fixed (#(+ % %1 %3) 2 :ignored 7) (#(+)) (#(%) (fn [] :called))])
(prn [:rest (#(prn [% %&]) 1) (#(first %&) 2 3)])

(defn make [offset]
  #(+ offset %2))

(let [p1__1# :source-name]
  (prn [:captures ((make 40) :unused 2)
        (#(do [% p1__1#]) :argument)
        (#(let [% (inc %)] %) 10)]))

(let [code '#(prn % %1 %&)
      params (second code)
      body (first (nnext code))]
  (prn [:quoted (= 'fn* (first code))
        (= (first params) (second body))
        (= (second body) (first (nnext body)))
        (= '& (second params))
        (= (first (nnext params)) (second (nnext body)))
        (not= (first params) '%)]))

(prn [:stable-symbol
      (loop [n 0 previous nil]
        (let [current (#(do '%) :arg)]
          (if (< n 2) (recur (inc n) current) (= current previous))))])
(prn [:distinct-literals (not= (#(do '%) :arg) (#(do '%) :arg))])
